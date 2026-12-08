mod common;

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{any, delete, get, patch, put};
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
use wlm_discord_bot::bot::moderation::unlock_channel_with_handle;
use wlm_discord_bot::bot::tomato_game::clear_splatted_across_tomato_network;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::channel_locks::NewChannelLockEntry;
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_ID: u64 = 1_382_491_029_384_756_900;
const BOT_UID: u64 = 1_400_000_000_000_001_001;
const BOT_OWNER_UID: u64 = 1_400_000_000_000_001_002;
const GUILD_OWNER_UID: u64 = 1_400_000_000_000_001_003;
const LIVE_ADMIN_UID: u64 = 1_400_000_000_000_001_004;
const SCOPED_ADMIN_UID: u64 = 1_400_000_000_000_001_005;
const CAT_LOCAL_ACTOR_UID: u64 = 1_400_000_000_000_001_006;
const WELCOME_WAGON_UID: u64 = 1_400_000_000_000_001_007;
const REGULAR_MEMBER_UID: u64 = 1_400_000_000_000_001_008;

const ROLE_BOT_TOP: u64 = 1_500_000_000_000_001_050;
const ROLE_ADMIN: u64 = 1_500_000_000_000_001_040;
const ROLE_SCOPED_ADMIN: u64 = 1_500_000_000_000_001_030;
const ROLE_CAT_LOCAL: u64 = 1_500_000_000_000_001_025;
const ROLE_WELCOME_WAGON: u64 = 1_500_000_000_000_001_020;
const ROLE_SPLATTED: u64 = 1_500_000_000_000_001_015;
const ROLE_SUPPORTER: u64 = 1_500_000_000_000_001_014;
const ROLE_UNAPPROVED: u64 = 1_500_000_000_000_001_013;
const ROLE_LOW_COSMETIC: u64 = 1_500_000_000_000_001_010;
const ROLE_MEMBER: u64 = 1_500_000_000_000_001_005;
const ROLE_CLONED_NEW: u64 = 1_500_000_000_000_001_999;

const CAT_A: u64 = 1_600_000_000_000_001_100;
const CAT_BOT_DENIED: u64 = 1_600_000_000_000_001_101;
const CH_PUBLIC: u64 = 1_600_000_000_000_001_201;
const CH_PRIVATE: u64 = 1_600_000_000_000_001_202;
const CH_CHILD_IN_A: u64 = 1_600_000_000_000_001_203;
const CH_CLEAN_UNLOCK: u64 = 1_600_000_000_000_001_204;
const CH_CLONED_NEW: u64 = 1_600_000_000_000_001_999;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    body: Value,
}

#[derive(Default)]
struct MockDiscordState {
    roles: Vec<Role>,
    channels: Vec<GuildChannel>,
    members: HashMap<u64, Member>,
    requests: Vec<RecordedRequest>,
    remove_role_response: Option<(StatusCode, Value)>,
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

fn role_ow(role_id: u64, allow: Permissions, deny: Permissions) -> PermissionOverwrite {
    PermissionOverwrite {
        allow,
        deny,
        kind: PermissionOverwriteType::Role(RoleId::new(role_id)),
    }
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
    if let Some(m) = guard.members.get(&uid) {
        (StatusCode::OK, axum::Json(serde_json::to_value(m).unwrap()))
    } else {
        (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"code": 10007, "message": "Unknown Member"})),
        )
    }
}

async fn mock_put_permission(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath((cid, oid)): AxumPath<(u64, u64)>,
    axum::Json(body): axum::Json<Value>,
) -> StatusCode {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "PUT".into(),
        path: format!("/channels/{cid}/permissions/{oid}"),
        body,
    });
    StatusCode::NO_CONTENT
}

async fn mock_delete_permission(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath((cid, oid)): AxumPath<(u64, u64)>,
) -> StatusCode {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "DELETE".into(),
        path: format!("/channels/{cid}/permissions/{oid}"),
        body: Value::Null,
    });
    StatusCode::NO_CONTENT
}

async fn mock_create_role(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(gid): AxumPath<u64>,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "POST".into(),
        path: format!("/guilds/{gid}/roles"),
        body: body.clone(),
    });
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Cloned Role");
    let perms_raw = body
        .get("permissions")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let role = make_role(
        ROLE_CLONED_NEW,
        name,
        2,
        Permissions::from_bits_truncate(perms_raw),
        false,
    );
    guard.roles.push(role.clone());
    (
        StatusCode::OK,
        axum::Json(serde_json::to_value(&role).unwrap()),
    )
}

async fn mock_patch_role(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath((gid, rid)): AxumPath<(u64, u64)>,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "PATCH".into(),
        path: format!("/guilds/{gid}/roles/{rid}"),
        body: body.clone(),
    });
    if let Some(role) = guard.roles.iter_mut().find(|r| r.id.get() == rid) {
        if let Some(name) = body.get("name").and_then(|v| v.as_str()) {
            role.name = name.parse().unwrap();
        }
        if let Some(perms_str) = body.get("permissions").and_then(|v| v.as_str())
            && let Ok(bits) = perms_str.parse::<u64>()
        {
            role.permissions = Permissions::from_bits_truncate(bits);
        }
        return (
            StatusCode::OK,
            axum::Json(serde_json::to_value(role).unwrap()),
        );
    }
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({"code": 10011, "message": "Unknown Role"})),
    )
}

async fn mock_create_channel(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(gid): AxumPath<u64>,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "POST".into(),
        path: format!("/guilds/{gid}/channels"),
        body: body.clone(),
    });
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("cloned-ch");
    let parent_id = body
        .get("parent_id")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok());
    let ch = make_channel(
        CH_CLONED_NEW,
        name,
        ChannelType::Text,
        parent_id,
        99,
        vec![],
    );
    (
        StatusCode::OK,
        axum::Json(serde_json::to_value(&ch).unwrap()),
    )
}

async fn mock_patch_channel(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(cid): AxumPath<u64>,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "PATCH".into(),
        path: format!("/channels/{cid}"),
        body,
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
    axum::Json(body): axum::Json<Value>,
) -> StatusCode {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "PATCH".into(),
        path: format!("/guilds/{gid}/channels"),
        body,
    });
    StatusCode::NO_CONTENT
}

async fn mock_delete_channel(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(cid): AxumPath<u64>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "DELETE".into(),
        path: format!("/channels/{cid}"),
        body: Value::Null,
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

async fn mock_delete_member_role(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath((gid, uid, rid)): AxumPath<(u64, u64, u64)>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "DELETE".into(),
        path: format!("/guilds/{gid}/members/{uid}/roles/{rid}"),
        body: Value::Null,
    });
    if let Some((status, body)) = guard.remove_role_response.clone() {
        return (status, axum::Json(body));
    }
    (StatusCode::NO_CONTENT, axum::Json(Value::Null))
}

async fn mock_fallback(
    AxumState(mock): AxumState<SharedMock>,
    req: Request<Body>,
) -> (StatusCode, axum::Json<Value>) {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method,
        path,
        body: Value::Null,
    });
    (StatusCode::NO_CONTENT, axum::Json(Value::Null))
}

fn mock_discord_subrouter(mock: SharedMock) -> Router {
    Router::new()
        .route(
            "/guilds/{gid}/roles",
            get(mock_get_roles).post(mock_create_role),
        )
        .route("/guilds/{gid}/roles/{rid}", patch(mock_patch_role))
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
            "/channels/{cid}/permissions/{oid}",
            put(mock_put_permission).delete(mock_delete_permission),
        )
        .route(
            "/guilds/{gid}/members/{uid}/roles/{rid}",
            delete(mock_delete_member_role),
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
    http: Arc<serenity::Http>,
    cache: Arc<Cache>,
}

async fn build_fixture(bot_has_admin: bool) -> Fixture {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-b-studios-locks-test-secret-with-more-than-32-chars-xyz".into(),
    );
    env.insert("APPROVAL_MEMBER_ROLE_ID".into(), ROLE_MEMBER.to_string());
    env.insert(
        "APPROVAL_UNAPPROVED_ROLE_ID".into(),
        ROLE_UNAPPROVED.to_string(),
    );
    env.insert(
        "WELCOME_WAGON_ROLE_ID".into(),
        ROLE_WELCOME_WAGON.to_string(),
    );
    env.insert("SUPPORTER_ROLE_ID".into(), ROLE_SUPPORTER.to_string());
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

    // Ensure guild row & settings exist for bot-bound role checks and splatted tests.
    db::guilds::upsert_guild(&pool, GUILD_ID, "Wave B Test Guild", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_ID)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO guild_settings (guild_id, tomato_splatted_role_id, tomato_splatted_role_enabled, approval_unapproved_role_id, approval_member_role_id, welcome_wagon_role_id)
         VALUES ($1, $2, TRUE, $3, $4, $5)
         ON CONFLICT (guild_id) DO UPDATE SET
            tomato_splatted_role_id = EXCLUDED.tomato_splatted_role_id,
            tomato_splatted_role_enabled = TRUE,
            approval_unapproved_role_id = EXCLUDED.approval_unapproved_role_id,
            approval_member_role_id = EXCLUDED.approval_member_role_id,
            welcome_wagon_role_id = EXCLUDED.welcome_wagon_role_id",
    )
    .bind(GUILD_ID as i64)
    .bind(ROLE_SPLATTED as i64)
    .bind(ROLE_UNAPPROVED as i64)
    .bind(ROLE_MEMBER as i64)
    .bind(ROLE_WELCOME_WAGON as i64)
    .execute(&pool)
    .await
    .unwrap();
    state.invalidate_guild_config(GUILD_ID);

    let bot_perms = if bot_has_admin {
        Permissions::ADMINISTRATOR
    } else {
        Permissions::VIEW_CHANNEL
            | Permissions::MANAGE_CHANNELS
            | Permissions::MANAGE_ROLES
            | Permissions::SEND_MESSAGES
    };

    let roles = vec![
        make_role(
            GUILD_ID,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            false,
        ),
        make_role(ROLE_MEMBER, "Member", 1, Permissions::empty(), false),
        make_role(
            ROLE_LOW_COSMETIC,
            "Cosmetic",
            3,
            Permissions::empty(),
            false,
        ),
        make_role(
            ROLE_UNAPPROVED,
            "Waiting Room",
            4,
            Permissions::empty(),
            false,
        ),
        make_role(ROLE_SUPPORTER, "Supporter", 5, Permissions::empty(), false),
        make_role(ROLE_SPLATTED, "🍅 Splatted", 6, Permissions::empty(), false),
        make_role(
            ROLE_WELCOME_WAGON,
            "Welcome Wagon",
            10,
            Permissions::empty(),
            false,
        ),
        make_role(
            ROLE_CAT_LOCAL,
            "Category Steward",
            15,
            Permissions::MANAGE_GUILD,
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
                | Permissions::SEND_MESSAGES
                | Permissions::READ_MESSAGE_HISTORY,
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
        make_member(CAT_LOCAL_ACTOR_UID, "cat-local", &[ROLE_CAT_LOCAL]),
        make_member(WELCOME_WAGON_UID, "welcome-wagon", &[ROLE_WELCOME_WAGON]),
        make_member(
            REGULAR_MEMBER_UID,
            "regular-member",
            &[ROLE_MEMBER, ROLE_SPLATTED],
        ),
    ];

    let cat_a = make_channel(
        CAT_A,
        "Community",
        ChannelType::Category,
        None,
        0,
        vec![
            role_ow(
                ROLE_CAT_LOCAL,
                Permissions::VIEW_CHANNEL
                    | Permissions::MANAGE_CHANNELS
                    | Permissions::MANAGE_ROLES
                    | Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
            role_ow(
                ROLE_LOW_COSMETIC,
                Permissions::empty(),
                Permissions::MENTION_EVERYONE,
            ),
        ],
    );
    let cat_bot_denied = make_channel(
        CAT_BOT_DENIED,
        "Bot Denied Category",
        ChannelType::Category,
        None,
        1,
        vec![role_ow(
            ROLE_BOT_TOP,
            Permissions::empty(),
            Permissions::MANAGE_CHANNELS,
        )],
    );
    let ch_public = make_channel(
        CH_PUBLIC,
        "general",
        ChannelType::Text,
        None,
        0,
        vec![
            role_ow(
                ROLE_LOW_COSMETIC,
                Permissions::MANAGE_WEBHOOKS | Permissions::SEND_MESSAGES,
                Permissions::MANAGE_THREADS,
            ),
            role_ow(
                ROLE_MEMBER,
                Permissions::SEND_MESSAGES,
                Permissions::READ_MESSAGE_HISTORY,
            ),
        ],
    );
    let ch_private = make_channel(
        CH_PRIVATE,
        "secret-council",
        ChannelType::Text,
        None,
        1,
        vec![
            role_ow(GUILD_ID, Permissions::empty(), Permissions::VIEW_CHANNEL),
            role_ow(
                ROLE_LOW_COSMETIC,
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
        ],
    );
    let ch_child_in_a = make_channel(
        CH_CHILD_IN_A,
        "community-chat",
        ChannelType::Text,
        Some(CAT_A),
        0,
        vec![
            role_ow(
                ROLE_CAT_LOCAL,
                Permissions::VIEW_CHANNEL
                    | Permissions::MANAGE_CHANNELS
                    | Permissions::MANAGE_ROLES
                    | Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
            role_ow(
                ROLE_LOW_COSMETIC,
                Permissions::SEND_MESSAGES,
                Permissions::MANAGE_WEBHOOKS,
            ),
        ],
    );
    let ch_clean_unlock = make_channel(
        CH_CLEAN_UNLOCK,
        "clean-unlock",
        ChannelType::Text,
        None,
        2,
        vec![role_ow(
            GUILD_ID,
            Permissions::empty(),
            Permissions::SEND_MESSAGES | Permissions::SEND_MESSAGES_IN_THREADS,
        )],
    );
    let channels = vec![
        cat_a,
        cat_bot_denied,
        ch_public,
        ch_private,
        ch_child_in_a,
        ch_clean_unlock,
    ];

    let mock = Arc::new(Mutex::new(MockDiscordState {
        roles: roles.clone(),
        channels: channels.clone(),
        members: members_vec
            .iter()
            .map(|m| (m.user.id.get(), m.clone()))
            .collect(),
        requests: Vec::new(),
        remove_role_response: None,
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
    guild.name = "Wave B Test Guild".parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);
    for r in &roles {
        guild.roles.insert(r.clone());
    }
    for m in &members_vec {
        guild.members.insert(m.clone());
    }
    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(&channels).unwrap();
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    state
        .mark_bot_ready(
            "wlm-test-bot".to_string(),
            BOT_UID,
            DiscordHandle {
                http: http.clone(),
                cache: cache.clone(),
            },
        )
        .await;

    let app = api::build_router(state.clone());
    Fixture {
        state,
        app,
        mock,
        http,
        cache,
    }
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

#[tokio::test]
async fn test_studio02_overwrite_deny_clear_delete_and_live_demotion() {
    let fx = build_fixture(true).await;
    let scoped_cookie = create_signed_session_cookie(
        &fx.state,
        "wb-scoped-1",
        SCOPED_ADMIN_UID,
        true,
        false,
        false,
    )
    .await;

    // 1a. Adding DENY: MENTION_EVERYONE (outside scoped actor's ceiling) -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        &scoped_cookie,
        Some(json!({
            "allow": (Permissions::MANAGE_WEBHOOKS | Permissions::SEND_MESSAGES).bits().to_string(),
            "deny": (Permissions::MANAGE_THREADS | Permissions::MENTION_EVERYONE).bits().to_string(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 1b. Clearing existing out-of-ceiling ALLOW (MANAGE_WEBHOOKS) via PUT -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        &scoped_cookie,
        Some(json!({
            "allow": Permissions::SEND_MESSAGES.bits().to_string(),
            "deny": Permissions::MANAGE_THREADS.bits().to_string(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 1c. Clearing existing out-of-ceiling DENY (MANAGE_THREADS) via PUT -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        &scoped_cookie,
        Some(json!({
            "allow": (Permissions::MANAGE_WEBHOOKS | Permissions::SEND_MESSAGES).bits().to_string(),
            "deny": "0",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 1d. DELETE overwrite carrying out-of-ceiling MANAGE_WEBHOOKS/MANAGE_THREADS -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::DELETE,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        &scoped_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    assert!(
        fx.mock.lock().await.requests.is_empty(),
        "blocked overwrite edits must never mutate Discord permissions"
    );

    // 1e. Toggling ONLY in-ceiling SEND_MESSAGES while preserving untouched out-of-ceiling bits -> 200
    let (status, body) = send_req(
        &fx.app,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        &scoped_cookie,
        Some(json!({
            "allow": Permissions::MANAGE_WEBHOOKS.bits().to_string(),
            "deny": (Permissions::MANAGE_THREADS | Permissions::SEND_MESSAGES).bits().to_string(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "response: {body}");

    // 1f. DELETE overwrite whose bits are all within actor ceiling (ROLE_MEMBER) -> 200
    let (status, body) = send_req(
        &fx.app,
        Method::DELETE,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_MEMBER}"),
        &scoped_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "response: {body}");

    // 1g. Live REST demotion: strip ROLE_SCOPED_ADMIN on live Discord while cache remains stale -> 403
    {
        let mut mock = fx.mock.lock().await;
        mock.requests.clear();
        mock.members.insert(
            SCOPED_ADMIN_UID,
            make_member(SCOPED_ADMIN_UID, "scoped-admin", &[ROLE_MEMBER]),
        );
    }
    let (status, _) = send_req(
        &fx.app,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_MEMBER}"),
        &scoped_cookie,
        Some(json!({
            "allow": Permissions::SEND_MESSAGES.bits().to_string(),
            "deny": "0",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let write_reqs: Vec<_> = fx
        .mock
        .lock()
        .await
        .requests
        .iter()
        .filter(|r| r.method == "PUT" || r.method == "DELETE")
        .cloned()
        .collect();
    assert!(
        write_reqs.is_empty(),
        "live-demoted actor must never execute permission writes: {write_reqs:?}"
    );
}

#[tokio::test]
async fn test_studio02_channels_studio_symmetric_diff_and_clone_role_deny_ceiling() {
    let fx = build_fixture(true).await;
    let scoped_cookie = create_signed_session_cookie(
        &fx.state,
        "wb-scoped-1",
        SCOPED_ADMIN_UID,
        true,
        false,
        false,
    )
    .await;

    // 2a. Syncing CH_CHILD_IN_A with CAT_A changes out-of-ceiling DENY bits (MENTION_EVERYONE & MANAGE_WEBHOOKS) -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/channels/{CH_CHILD_IN_A}/sync-permissions"),
        &scoped_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 2b. Cloning CH_CHILD_IN_A with copy_permissions=true copies DENY: MANAGE_WEBHOOKS outside ceiling -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/channels/{CH_CHILD_IN_A}/clone"),
        &scoped_cookie,
        Some(json!({
            "name": "community-clone",
            "parent_id": CAT_A.to_string(),
            "copy_permissions": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 2c. Bulk sync_permissions on CH_CHILD_IN_A skips/blocks without sending Discord PATCH
    let (status, body) = send_req(
        &fx.app,
        Method::POST,
        "/api/channels/bulk",
        &scoped_cookie,
        Some(json!({
            "channel_ids": [CH_CHILD_IN_A.to_string()],
            "action": "sync_permissions",
        })),
    )
    .await;
    assert!(
        status == StatusCode::FORBIDDEN
            || (status == StatusCode::OK
                && body["updated"].as_array().is_some_and(|a| a.is_empty())
                && body["failed"].as_array().is_some_and(|a| a.len() == 1)),
        "bulk sync must not apply out-of-ceiling DENY bits: status={status} body={body}"
    );
    assert!(
        !fx.mock
            .lock()
            .await
            .requests
            .iter()
            .any(|r| r.method == "PATCH" || r.method == "POST"),
        "blocked channel operations must not write to Discord"
    );

    // 2d. Cloning ROLE_LOW_COSMETIC with copy_overwrites=true by SCOPED_ADMIN:
    // CH_CHILD_IN_A has DENY: MANAGE_WEBHOOKS (outside ceiling), so it MUST be rejected/failed (not PUT).
    let (status, body) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/roles/{ROLE_LOW_COSMETIC}/clone"),
        &scoped_cookie,
        Some(json!({
            "name": "Cosmetic Clone",
            "copy_overwrites": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "clone response: {body}");
    let put_paths: Vec<String> = fx
        .mock
        .lock()
        .await
        .requests
        .iter()
        .filter(|r| r.method == "PUT")
        .map(|r| r.path.clone())
        .collect();
    assert!(
        !put_paths
            .iter()
            .any(|p| p.contains(&CH_CHILD_IN_A.to_string())),
        "clone_role must NOT copy overwrite carrying out-of-ceiling DENY bit: {put_paths:?}"
    );
    assert!(
        !put_paths.iter().any(|p| p.contains(&CH_PUBLIC.to_string())),
        "clone_role must NOT copy overwrite carrying out-of-ceiling ALLOW/DENY bits: {put_paths:?}"
    );
}

#[tokio::test]
async fn test_studio03_private_channel_disclosure_blocked() {
    let fx = build_fixture(true).await;
    let scoped_cookie = create_signed_session_cookie(
        &fx.state,
        "wb-scoped-1",
        SCOPED_ADMIN_UID,
        true,
        false,
        false,
    )
    .await;
    let ww_cookie =
        create_signed_session_cookie(&fx.state, "wb-ww-1", WELCOME_WAGON_UID, false, false, true)
            .await;
    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wb-admin-1", LIVE_ADMIN_UID, true, false, false)
            .await;

    // 3a. GET /api/roles/matrix filters CH_PRIVATE for scoped-admin & welcome-wagon
    for (label, cookie) in [("scoped", &scoped_cookie), ("welcome_wagon", &ww_cookie)] {
        let (status, body) =
            send_req(&fx.app, Method::GET, "/api/roles/matrix", cookie, None).await;
        assert_eq!(status, StatusCode::OK, "{label}: {body}");
        let raw = body.to_string();
        assert!(
            !raw.contains(&CH_PRIVATE.to_string()) && !raw.contains("secret-council"),
            "{label} must never see private channel ID/name in roles matrix: {raw}"
        );
        assert!(
            body["hidden_channel_count"].as_u64().unwrap_or(0) >= 1,
            "{label} hidden_channel_count should reflect filtered private channel: {body}"
        );
    }

    // Live ADMINISTRATOR still sees CH_PRIVATE
    let (status, admin_matrix) = send_req(
        &fx.app,
        Method::GET,
        "/api/roles/matrix",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(admin_matrix.to_string().contains(&CH_PRIVATE.to_string()));

    // 3b. GET /api/channels/studio filters CH_PRIVATE for scoped-admin, visible for live-admin
    let (status, scoped_studio) = send_req(
        &fx.app,
        Method::GET,
        "/api/channels/studio",
        &scoped_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let scoped_raw = scoped_studio.to_string();
    assert!(
        !scoped_raw.contains(&CH_PRIVATE.to_string()) && !scoped_raw.contains("secret-council"),
        "scoped-admin must never see private channel in channels studio"
    );
    assert!(scoped_studio["hidden_channel_count"].as_u64().unwrap_or(0) >= 1);

    let (status, admin_studio) = send_req(
        &fx.app,
        Method::GET,
        "/api/channels/studio",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(admin_studio.to_string().contains(&CH_PRIVATE.to_string()));

    // 3c. Single-channel mutations on CH_PRIVATE by actor lacking VIEW_CHANNEL -> 404 NOT_FOUND
    let (status, _) = send_req(
        &fx.app,
        Method::PATCH,
        &format!("/api/channels/{CH_PRIVATE}"),
        &scoped_cookie,
        Some(json!({ "name": "renamed-secret" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/channels/{CH_PRIVATE}/sync-permissions"),
        &scoped_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/channels/{CH_PRIVATE}/clone"),
        &scoped_cookie,
        Some(json!({ "name": "secret-copy", "copy_permissions": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send_req(
        &fx.app,
        Method::DELETE,
        &format!("/api/channels/{CH_PRIVATE}?confirm=true"),
        &scoped_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 3d. POST /api/roles/{ROLE_LOW_COSMETIC}/clone skips CH_PRIVATE anonymously with zero ID/name leakage
    let (status, clone_body) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/roles/{ROLE_LOW_COSMETIC}/clone"),
        &scoped_cookie,
        Some(json!({
            "name": "No Leak Clone",
            "copy_overwrites": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "clone_body: {clone_body}");
    assert_eq!(clone_body["skipped_unviewable_count"].as_u64(), Some(1));
    let clone_raw = clone_body.to_string();
    assert!(
        !clone_raw.contains(&CH_PRIVATE.to_string()) && !clone_raw.contains("secret-council"),
        "clone_role response must never leak unviewable channel ID or name: {clone_raw}"
    );
}

#[tokio::test]
async fn test_studio04_uncategorized_guild_root_escalation_and_bot_dest_checks() {
    // bot_has_admin = false so CAT_BOT_DENIED's explicit bot DENY: MANAGE_CHANNELS takes effect!
    let fx = build_fixture(false).await;
    let cat_local_cookie = create_signed_session_cookie(
        &fx.state,
        "wb-cat-local-1",
        CAT_LOCAL_ACTOR_UID,
        true,
        false,
        false,
    )
    .await;
    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wb-admin-2", LIVE_ADMIN_UID, true, false, false)
            .await;

    // 4a. Cloning CH_CHILD_IN_A into guild root (parent_id: null) without guild-wide MANAGE_CHANNELS -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/channels/{CH_CHILD_IN_A}/clone"),
        &cat_local_cookie,
        Some(json!({
            "name": "root-escape",
            "parent_id": null,
            "copy_permissions": false,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4b. Moving CH_CHILD_IN_A out of CAT_A to guild root (parent_id: null) via PATCH -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::PATCH,
        &format!("/api/channels/{CH_CHILD_IN_A}"),
        &cat_local_cookie,
        Some(json!({
            "parent_id": null,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4c. Moving CH_CHILD_IN_A to guild root via PUT /api/channels/positions -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::PUT,
        "/api/channels/positions",
        &cat_local_cookie,
        Some(json!({
            "positions": [{
                "id": CH_CHILD_IN_A.to_string(),
                "position": 5,
                "parent_id": null,
                "lock_permissions": false,
            }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4d. Moving CH_CHILD_IN_A to guild root via POST /api/channels/bulk -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        "/api/channels/bulk",
        &cat_local_cookie,
        Some(json!({
            "channel_ids": [CH_CHILD_IN_A.to_string()],
            "action": "move_category",
            "parent_id": null,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 4e. Bot destination category check: bot lacks MANAGE_CHANNELS on CAT_BOT_DENIED -> 403
    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        "/api/channels",
        &admin_cookie,
        Some(json!({
            "name": "blocked-by-bot-dest",
            "kind": "text",
            "parent_id": CAT_BOT_DENIED.to_string(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send_req(
        &fx.app,
        Method::PATCH,
        &format!("/api/channels/{CH_CHILD_IN_A}"),
        &admin_cookie,
        Some(json!({
            "parent_id": CAT_BOT_DENIED.to_string(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/channels/{CH_CHILD_IN_A}/clone"),
        &admin_cookie,
        Some(json!({
            "name": "blocked-clone",
            "parent_id": CAT_BOT_DENIED.to_string(),
            "copy_permissions": false,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    assert!(
        !fx.mock
            .lock()
            .await
            .requests
            .iter()
            .any(|r| r.method == "POST" || r.method == "PATCH"),
        "blocked escalation / destination checks must never mutate Discord"
    );
}

#[tokio::test]
async fn test_mod03_chaos03_lock_guards_clone_skip_and_surgical_unlock() {
    let fx = build_fixture(true).await;
    let admin_cookie = create_signed_session_cookie(
        &fx.state,
        "wb-admin-session",
        LIVE_ADMIN_UID,
        true,
        false,
        false,
    )
    .await;

    // Seed active channel lock for CH_PUBLIC:
    // - @everyone had NO overwrite prior to lock (had_overwrite = false)
    // - ROLE_LOW_COSMETIC had allow=SEND_MESSAGES, deny=ATTACH_FILES prior to lock
    // - ROLE_MEMBER had NO overwrite prior to lock (had_overwrite = false)
    let lock_entries = [
        NewChannelLockEntry {
            role_id: GUILD_ID,
            had_overwrite: false,
            prev_allow: 0,
            prev_deny: 0,
        },
        NewChannelLockEntry {
            role_id: ROLE_LOW_COSMETIC,
            had_overwrite: true,
            prev_allow: Permissions::SEND_MESSAGES.bits(),
            prev_deny: Permissions::ATTACH_FILES.bits(),
        },
        NewChannelLockEntry {
            role_id: ROLE_MEMBER,
            had_overwrite: false,
            prev_allow: 0,
            prev_deny: 0,
        },
    ];
    let tok = db::channel_locks::save_lock_snapshots_with_token(
        &fx.state.pool,
        GUILD_ID,
        CH_PUBLIC,
        LIVE_ADMIN_UID,
        &lock_entries,
        None,
        false,
    )
    .await
    .unwrap();
    assert!(tok.is_some());

    // Simulate mid-lock live Discord edits on CH_PUBLIC:
    // - Staff made the channel private mid-lock by adding DENY: VIEW_CHANNEL on @everyone!
    // - Staff added ALLOW: READ_MESSAGE_HISTORY + DENY: VIEW_CHANNEL on ROLE_LOW_COSMETIC!
    // - ROLE_MEMBER has ONLY the temporary lock overwrite (DENY: SEND_MESSAGES | SEND_MESSAGES_IN_THREADS).
    {
        let mut mock = fx.mock.lock().await;
        if let Some(ch) = mock.channels.iter_mut().find(|c| c.id.get() == CH_PUBLIC) {
            ch.permission_overwrites = serde_json::from_value(
                serde_json::to_value(vec![
                    role_ow(
                        GUILD_ID,
                        Permissions::empty(),
                        Permissions::VIEW_CHANNEL
                            | Permissions::SEND_MESSAGES
                            | Permissions::SEND_MESSAGES_IN_THREADS,
                    ),
                    role_ow(
                        ROLE_LOW_COSMETIC,
                        Permissions::READ_MESSAGE_HISTORY,
                        Permissions::VIEW_CHANNEL
                            | Permissions::ATTACH_FILES
                            | Permissions::SEND_MESSAGES
                            | Permissions::SEND_MESSAGES_IN_THREADS,
                    ),
                    role_ow(
                        ROLE_MEMBER,
                        Permissions::empty(),
                        Permissions::SEND_MESSAGES | Permissions::SEND_MESSAGES_IN_THREADS,
                    ),
                ])
                .unwrap(),
            )
            .unwrap();
        }
    }

    // 5a. PUT /api/roles/channels/{CH_PUBLIC}/overwrites/{GUILD_ID} while locked -> 409 channel_locked
    let (status, body) = send_req(
        &fx.app,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{GUILD_ID}"),
        &admin_cookie,
        Some(json!({
            "allow": Permissions::SEND_MESSAGES.bits().to_string(),
            "deny": "0",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "body: {body}");
    assert_eq!(body["code"].as_str(), Some("channel_locked"));

    // 5b. DELETE /api/roles/channels/{CH_PUBLIC}/overwrites/{GUILD_ID} while locked -> 409 channel_locked
    let (status, body) = send_req(
        &fx.app,
        Method::DELETE,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{GUILD_ID}"),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "body: {body}");
    assert_eq!(body["code"].as_str(), Some("channel_locked"));

    // 5c. Cloning ROLE_LOW_COSMETIC while CH_PUBLIC is locked copies pre-lock lock bits (NOT temporary DENY: SEND_MESSAGES)
    let (status, body) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/roles/{ROLE_LOW_COSMETIC}/clone"),
        &admin_cookie,
        Some(json!({
            "name": "Unlocked Copy",
            "copy_overwrites": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "clone body: {body}");
    {
        let mock = fx.mock.lock().await;
        let ch_public_put = mock
            .requests
            .iter()
            .find(|r| {
                r.method == "PUT"
                    && r.path == format!("/channels/{CH_PUBLIC}/permissions/{ROLE_CLONED_NEW}")
            })
            .expect("expected overwrite PUT for cloned role on CH_PUBLIC");
        let allow_bits: u64 = ch_public_put.body["allow"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let deny_bits: u64 = ch_public_put.body["deny"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let allow = Permissions::from_bits_truncate(allow_bits);
        let deny = Permissions::from_bits_truncate(deny_bits);
        assert!(
            allow.contains(Permissions::SEND_MESSAGES),
            "cloned role should restore pre-lock ALLOW: SEND_MESSAGES, got allow={allow:?}"
        );
        assert!(
            !deny.intersects(Permissions::SEND_MESSAGES | Permissions::SEND_MESSAGES_IN_THREADS),
            "cloned role must NOT inherit temporary lock mute bits, got deny={deny:?}"
        );
        assert!(
            deny.contains(Permissions::VIEW_CHANNEL) && deny.contains(Permissions::ATTACH_FILES),
            "unrelated deny bits should be preserved, got deny={deny:?}"
        );
    }

    // Cloning ROLE_MEMBER while CH_PUBLIC is locked skips lock-only overwrite entirely!
    fx.mock.lock().await.requests.clear();
    let (status, body) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/roles/{ROLE_MEMBER}/clone"),
        &admin_cookie,
        Some(json!({
            "name": "Member Copy",
            "copy_overwrites": true,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "clone member body: {body}");
    assert!(
        !fx.mock
            .lock()
            .await
            .requests
            .iter()
            .any(|r| r.method == "PUT" && r.path.starts_with(&format!("/channels/{CH_PUBLIC}/"))),
        "lock-only overwrite on ROLE_MEMBER must be skipped during clone"
    );

    // 5d. Surgical unlock on CH_PUBLIC: preserves mid-lock DENY: VIEW_CHANNEL on @everyone (PUT, NOT DELETE!)
    fx.mock.lock().await.requests.clear();
    unlock_channel_with_handle(
        &fx.http,
        &fx.cache,
        &fx.state,
        GuildId::new(GUILD_ID),
        ChannelId::new(CH_PUBLIC),
        LIVE_ADMIN_UID,
        "live-admin".into(),
        Some("Surgical unlock verification".into()),
        false,
    )
    .await
    .expect("surgical unlock must succeed");

    {
        let mock = fx.mock.lock().await;
        // @everyone had !had_overwrite, BUT mid-lock DENY: VIEW_CHANNEL must prevent DELETE and PUT deny=VIEW_CHANNEL!
        assert!(
            !mock.requests.iter().any(|r| r.method == "DELETE"
                && r.path == format!("/channels/{CH_PUBLIC}/permissions/{GUILD_ID}")),
            "unlock must NEVER delete @everyone overwrite when mid-lock DENY VIEW_CHANNEL exists!"
        );
        let ev_put = mock
            .requests
            .iter()
            .find(|r| {
                r.method == "PUT"
                    && r.path == format!("/channels/{CH_PUBLIC}/permissions/{GUILD_ID}")
            })
            .expect("expected PUT for @everyone preserving VIEW_CHANNEL deny");
        assert_eq!(ev_put.body["allow"].as_str(), Some("0"));
        assert_eq!(
            ev_put.body["deny"].as_str(),
            Some(Permissions::VIEW_CHANNEL.bits().to_string().as_str())
        );

        // ROLE_LOW_COSMETIC restores SEND_MESSAGES while preserving READ_MESSAGE_HISTORY + VIEW_CHANNEL + ATTACH_FILES!
        let cos_put = mock
            .requests
            .iter()
            .find(|r| {
                r.method == "PUT"
                    && r.path == format!("/channels/{CH_PUBLIC}/permissions/{ROLE_LOW_COSMETIC}")
            })
            .expect("expected PUT for ROLE_LOW_COSMETIC");
        let expected_allow =
            (Permissions::READ_MESSAGE_HISTORY | Permissions::SEND_MESSAGES).bits();
        let expected_deny = (Permissions::VIEW_CHANNEL | Permissions::ATTACH_FILES).bits();
        assert_eq!(
            cos_put.body["allow"].as_str(),
            Some(expected_allow.to_string().as_str())
        );
        assert_eq!(
            cos_put.body["deny"].as_str(),
            Some(expected_deny.to_string().as_str())
        );

        // ROLE_MEMBER had !had_overwrite AND no mid-lock unrelated edits -> MUST call DELETE!
        assert!(
            mock.requests.iter().any(|r| r.method == "DELETE"
                && r.path == format!("/channels/{CH_PUBLIC}/permissions/{ROLE_MEMBER}")),
            "lock-only role overwrite with no mid-lock edits must still be deleted cleanly"
        );
    }

    // 5e. Clean unlock on CH_CLEAN_UNLOCK (!had_overwrite, no mid-lock edits) -> calls DELETE!
    let clean_entry = [NewChannelLockEntry {
        role_id: GUILD_ID,
        had_overwrite: false,
        prev_allow: 0,
        prev_deny: 0,
    }];
    db::channel_locks::save_lock_snapshots_with_token(
        &fx.state.pool,
        GUILD_ID,
        CH_CLEAN_UNLOCK,
        LIVE_ADMIN_UID,
        &clean_entry,
        None,
        false,
    )
    .await
    .unwrap();
    fx.mock.lock().await.requests.clear();
    unlock_channel_with_handle(
        &fx.http,
        &fx.cache,
        &fx.state,
        GuildId::new(GUILD_ID),
        ChannelId::new(CH_CLEAN_UNLOCK),
        LIVE_ADMIN_UID,
        "live-admin".into(),
        None,
        false,
    )
    .await
    .expect("clean unlock must succeed");
    assert!(
        fx.mock
            .lock()
            .await
            .requests
            .iter()
            .any(|r| r.method == "DELETE"
                && r.path == format!("/channels/{CH_CLEAN_UNLOCK}/permissions/{GUILD_ID}")),
        "clean unlock with no mid-lock edits should DELETE the temporary overwrite"
    );
}

#[tokio::test]
async fn test_chaos04_game04_protected_bot_roles_and_splatted_recovery() {
    let fx = build_fixture(true).await;
    let admin_cookie = create_signed_session_cookie(
        &fx.state,
        "wb-admin-session",
        LIVE_ADMIN_UID,
        true,
        false,
        false,
    )
    .await;

    // 6a-6c. Adding elevated permissions to Splatted, Supporter, and Waiting Room roles -> 409 Conflict
    for (rid, perm) in [
        (ROLE_SPLATTED, Permissions::MANAGE_NICKNAMES),
        (ROLE_SUPPORTER, Permissions::MODERATE_MEMBERS),
        (ROLE_UNAPPROVED, Permissions::BAN_MEMBERS),
    ] {
        let (status, body) = send_req(
            &fx.app,
            Method::PATCH,
            &format!("/api/roles/{rid}"),
            &admin_cookie,
            Some(json!({
                "permissions": perm.bits().to_string(),
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "role {rid}: {body}");
        assert_eq!(
            body["code"].as_str(),
            Some("protected_bot_role_permissions"),
            "role {rid}: {body}"
        );
    }
    assert!(
        !fx.mock
            .lock()
            .await
            .requests
            .iter()
            .any(|r| r.method == "PATCH"),
        "blocked bot-role elevation must never call Discord PATCH"
    );

    // 6d. Cosmetic edit on ROLE_SPLATTED (no elevated perms added) -> 200 OK
    let (status, body) = send_req(
        &fx.app,
        Method::PATCH,
        &format!("/api/roles/{ROLE_SPLATTED}"),
        &admin_cookie,
        Some(json!({
            "color": 16724787,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cosmetic edit failed: {body}");

    // 6e. Recoverable 403 Missing Permissions (50013) on splatted role removal -> retains retry row!
    {
        let mut mock = fx.mock.lock().await;
        mock.remove_role_response = Some((
            StatusCode::FORBIDDEN,
            json!({"code": 50013, "message": "Missing Permissions"}),
        ));
    }
    clear_splatted_across_tomato_network(
        &fx.http,
        &fx.cache,
        &fx.state,
        GUILD_ID,
        UserId::new(REGULAR_MEMBER_UID),
    )
    .await;
    let retry_row =
        db::tomato::get_user_splatted_until(&fx.state.pool, GUILD_ID, REGULAR_MEMBER_UID)
            .await
            .unwrap();
    assert!(
        retry_row.is_some(),
        "403 Missing Permissions MUST keep/queue tomato_splatted_states row for retry!"
    );

    // 6f. Permanent 404 Unknown Member (10007) -> clears DB row without re-queuing!
    {
        let mut mock = fx.mock.lock().await;
        mock.remove_role_response = Some((
            StatusCode::NOT_FOUND,
            json!({"code": 10007, "message": "Unknown Member"}),
        ));
    }
    clear_splatted_across_tomato_network(
        &fx.http,
        &fx.cache,
        &fx.state,
        GUILD_ID,
        UserId::new(REGULAR_MEMBER_UID),
    )
    .await;
    let cleared_member =
        db::tomato::get_user_splatted_until(&fx.state.pool, GUILD_ID, REGULAR_MEMBER_UID)
            .await
            .unwrap();
    assert!(
        cleared_member.is_none(),
        "10007 Unknown Member must clear tomato_splatted_states cleanly"
    );

    // 6g. Permanent 404 Unknown Role (10011) -> clears DB row without re-queuing!
    db::tomato::mark_splatted_retry_pending(&fx.state.pool, GUILD_ID, REGULAR_MEMBER_UID)
        .await
        .unwrap();
    {
        let mut mock = fx.mock.lock().await;
        mock.remove_role_response = Some((
            StatusCode::NOT_FOUND,
            json!({"code": 10011, "message": "Unknown Role"}),
        ));
    }
    clear_splatted_across_tomato_network(
        &fx.http,
        &fx.cache,
        &fx.state,
        GUILD_ID,
        UserId::new(REGULAR_MEMBER_UID),
    )
    .await;
    let cleared_role =
        db::tomato::get_user_splatted_until(&fx.state.pool, GUILD_ID, REGULAR_MEMBER_UID)
            .await
            .unwrap();
    assert!(
        cleared_role.is_none(),
        "10011 Unknown Role must clear tomato_splatted_states cleanly"
    );
}
