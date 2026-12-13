mod common;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path as AxumPath, Query as AxumQuery, State as AxumState};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{delete, get, post, put};
use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::Message;
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{ApplicationId, GenericChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    AbortOnDrop, create_signed_member_session_cookie, create_signed_session_cookie, test_pool,
};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::bot::all_commands;
use wlm_discord_bot::bot::automod::{
    clamp_discord_audit_reason, evaluate_and_enforce_message_with_handles,
    invalidate_automod_rules_cache, is_raid_mode_effectively_active, push_raid_join_with_overflow,
};
use wlm_discord_bot::bot::flag_abuse::{
    VelocityEvalInput, evaluate_channel_velocity, on_channel_flag_persisted,
    on_dedup_blocked_yellow_attempt, post_flag_abuse_staff_card,
};
use wlm_discord_bot::bot::moderation::{ModLogCard, spawn_temp_ban_expiry_task};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::automod::{
    self as db_automod, AutomodRuleInput, RaidModeRow, deactivate_raid_mode,
};
use wlm_discord_bot::db::flag_abuse::{
    self as db_flag_abuse, SafetyFlagSettingsInput, validate_settings_input,
};
use wlm_discord_bot::db::moderation_cases::{
    APPEALABLE_ACTIONS, create_temp_ban, resolve_appeal, submit_appeal, void_case_with_outcome,
};
use wlm_discord_bot::db::warnings::{self, FlagType};
use wlm_discord_bot::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, truncate_discord_audit_reason,
};
use wlm_discord_bot::state::{AppState, DiscordHandle};

const BOT_UID: u64 = 1_661_000_000_000_000_001;
const BOT_OWNER_UID: u64 = 1_661_000_000_000_000_002;
const GUILD_OWNER_UID: u64 = 1_661_000_000_000_000_003;
const ADMIN_UID: u64 = 1_661_000_000_000_000_004;
const MOD_UID: u64 = 1_661_000_000_000_000_005;
const TARGET_A_UID: u64 = 1_661_000_000_000_000_010;
const TARGET_B_UID: u64 = 1_661_000_000_000_000_011;
const EXTERNAL_BOT_UID: u64 = 1_661_000_000_000_000_090;
const EXTERNAL_HUMAN_UID: u64 = 1_661_000_000_000_000_091;
const UNKNOWN_UID: u64 = 1_661_000_000_000_000_099;

const ROLE_BOT: u64 = 1_662_000_000_000_000_050;
const ROLE_ADMIN: u64 = 1_662_000_000_000_000_040;
const ROLE_MOD: u64 = 1_662_000_000_000_000_030;
const ROLE_MEMBER: u64 = 1_662_000_000_000_000_005;

const CH_GENERAL: u64 = 1_663_000_000_000_000_001;
const CH_OTHER: u64 = 1_663_000_000_000_000_002;
const CH_ALREADY_SLOW: u64 = 1_663_000_000_000_000_003;
const CH_PRIVATE_STAFF: u64 = 1_663_000_000_000_000_004;
const CH_EXEMPT: u64 = 1_663_000_000_000_000_005;
const CH_MOD_LOG: u64 = 1_663_000_000_000_000_010;
const CH_FLAG_ALERTS: u64 = 1_663_000_000_000_000_011;
const CAT_EXEMPT: u64 = 1_663_000_000_000_000_090;
const CH_IN_EXEMPT_CAT: u64 = 1_663_000_000_000_000_091;
const TH_UNCACHED_EXEMPT_PARENT: u64 = 1_663_000_000_000_000_101;
const TH_UNCACHED_EXEMPT_CAT: u64 = 1_663_000_000_000_000_102;
const TH_UNCACHED_ERROR_500: u64 = 1_663_000_000_000_000_103;

fn build_state(pool: sqlx::PgPool, guild_id: u64) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), ROLE_MOD.to_string());
    env.insert("MOD_LOG_CHANNEL_ID".into(), CH_MOD_LOG.to_string());
    env.insert("FLAG_ALERT_CHANNEL_ID".into(), CH_FLAG_ALERTS.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-c-mod-hygiene-session-secret-0123456789abcdef012345".into(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req_builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header("x-requested-with", "fetch");
    let req = match body {
        Some(payload) => req_builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap(),
        None => req_builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

fn snowflake_for_unix_secs(unix_secs: i64, seq: u64) -> u64 {
    const DISCORD_EPOCH_MS: i64 = 1_420_070_400_000;
    let ms = (unix_secs * 1_000 - DISCORD_EPOCH_MS).max(1) as u64;
    (ms << 22) | (seq & 0x3F_FFFF)
}

#[derive(Default)]
struct MockDiscordRecorder {
    guild_id: u64,
    fail_flag_alerts_403: AtomicBool,
    fail_sync_guild_commands_500: AtomicBool,
    deleted_messages: AtomicUsize,
    kick_reasons: Mutex<Vec<Option<String>>>,
    ban_reasons: Mutex<Vec<Option<String>>>,
    unban_calls: Mutex<Vec<(u64, Option<String>)>>,
    current_bans: Mutex<HashMap<u64, String>>,
    posted_messages: Mutex<Vec<(u64, String)>>,
    channel_patches: Mutex<Vec<(u64, Value, Option<String>)>>,
    audit_log_ban_adds: Mutex<Vec<Value>>,
    audit_log_ban_removes: Mutex<Vec<Value>>,
    non_members: Mutex<HashSet<u64>>,
}

async fn spawn_mock_discord_server(
    guild_id: u64,
) -> (String, Arc<MockDiscordRecorder>, AbortOnDrop) {
    let rec = Arc::new(MockDiscordRecorder {
        guild_id,
        non_members: Mutex::new(HashSet::from([
            BOT_OWNER_UID,
            EXTERNAL_BOT_UID,
            EXTERNAL_HUMAN_UID,
            UNKNOWN_UID,
        ])),
        ..Default::default()
    });

    async fn create_dm() -> (StatusCode, String) {
        (
            StatusCode::OK,
            json!({
                "id": "1669000000000000001",
                "type": 1,
                "recipients": []
            })
            .to_string(),
        )
    }

    async fn post_message(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumPath(channel_id): AxumPath<u64>,
        body: String,
    ) -> (StatusCode, String) {
        if channel_id == CH_FLAG_ALERTS && rec.fail_flag_alerts_403.load(Ordering::SeqCst) {
            return (
                StatusCode::FORBIDDEN,
                json!({ "code": 50013, "message": "Missing Permissions" }).to_string(),
            );
        }
        rec.posted_messages.lock().unwrap().push((channel_id, body));
        (
            StatusCode::OK,
            json!({
                "id": "1669000000000000100",
                "channel_id": channel_id.to_string(),
                "author": {
                    "id": BOT_UID.to_string(),
                    "username": "wlm-wave-c-bot",
                    "discriminator": "0",
                    "bot": true
                },
                "content": "",
                "timestamp": "2026-12-07T12:00:00Z",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0
            })
            .to_string(),
        )
    }

    async fn delete_message(AxumState(rec): AxumState<Arc<MockDiscordRecorder>>) -> StatusCode {
        rec.deleted_messages.fetch_add(1, Ordering::SeqCst);
        StatusCode::NO_CONTENT
    }

    async fn get_channel(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumPath(channel_id): AxumPath<u64>,
    ) -> (StatusCode, String) {
        if channel_id == TH_UNCACHED_ERROR_500 {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "message": "Discord transient error" }).to_string(),
            );
        }
        if channel_id == TH_UNCACHED_EXEMPT_PARENT || channel_id == TH_UNCACHED_EXEMPT_CAT {
            let parent_id = if channel_id == TH_UNCACHED_EXEMPT_PARENT {
                CH_EXEMPT
            } else {
                CH_IN_EXEMPT_CAT
            };
            return (
                StatusCode::OK,
                json!({
                    "id": channel_id.to_string(),
                    "type": 11,
                    "guild_id": rec.guild_id.to_string(),
                    "name": "uncached-thread",
                    "parent_id": parent_id.to_string(),
                    "owner_id": TARGET_A_UID.to_string(),
                    "member_count": 2,
                    "message_count": 3,
                    "total_message_sent": 3,
                    "thread_metadata": {
                        "archived": false,
                        "auto_archive_duration": 1440,
                        "archive_timestamp": "2026-12-07T12:00:00Z",
                        "locked": false
                    }
                })
                .to_string(),
            );
        }
        (
            StatusCode::OK,
            json!({
                "id": channel_id.to_string(),
                "type": 0,
                "guild_id": rec.guild_id.to_string(),
                "name": "mock-channel",
                "position": 1
            })
            .to_string(),
        )
    }

    async fn patch_channel(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumPath(channel_id): AxumPath<u64>,
        headers: HeaderMap,
        body: String,
    ) -> (StatusCode, String) {
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let reason = headers
            .get("x-audit-log-reason")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let rate_limit = parsed
            .get("rate_limit_per_user")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        rec.channel_patches
            .lock()
            .unwrap()
            .push((channel_id, parsed, reason));
        (
            StatusCode::OK,
            json!({
                "id": channel_id.to_string(),
                "type": 0,
                "guild_id": rec.guild_id.to_string(),
                "name": "mock-channel",
                "position": 1,
                "rate_limit_per_user": rate_limit
            })
            .to_string(),
        )
    }

    async fn get_member(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumPath((_guild_id, user_id)): AxumPath<(u64, u64)>,
    ) -> (StatusCode, String) {
        if rec.non_members.lock().unwrap().contains(&user_id) {
            return (
                StatusCode::NOT_FOUND,
                json!({ "code": 10007, "message": "Unknown Member" }).to_string(),
            );
        }
        let roles: Vec<String> = match user_id {
            BOT_UID => vec![ROLE_BOT.to_string()],
            ADMIN_UID => vec![ROLE_ADMIN.to_string()],
            MOD_UID => vec![ROLE_MOD.to_string()],
            GUILD_OWNER_UID => vec![],
            _ => vec![ROLE_MEMBER.to_string()],
        };
        (
            StatusCode::OK,
            json!({
                "user": {
                    "id": user_id.to_string(),
                    "username": format!("user_{user_id}"),
                    "discriminator": "0",
                    "bot": user_id == BOT_UID
                },
                "roles": roles,
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0
            })
            .to_string(),
        )
    }

    async fn get_user(AxumPath(user_id): AxumPath<u64>) -> (StatusCode, String) {
        if user_id == UNKNOWN_UID {
            return (
                StatusCode::NOT_FOUND,
                json!({ "code": 10013, "message": "Unknown User" }).to_string(),
            );
        }
        (
            StatusCode::OK,
            json!({
                "id": user_id.to_string(),
                "username": format!("ext_{user_id}"),
                "discriminator": "0",
                "bot": user_id == EXTERNAL_BOT_UID
            })
            .to_string(),
        )
    }

    async fn kick_member(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        headers: HeaderMap,
    ) -> StatusCode {
        let reason = headers
            .get("x-audit-log-reason")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        rec.kick_reasons.lock().unwrap().push(reason);
        StatusCode::NO_CONTENT
    }

    async fn ban_member(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        headers: HeaderMap,
    ) -> StatusCode {
        let reason = headers
            .get("x-audit-log-reason")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        rec.ban_reasons.lock().unwrap().push(reason);
        StatusCode::NO_CONTENT
    }

    async fn get_ban(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumPath((_guild_id, user_id)): AxumPath<(u64, u64)>,
    ) -> (StatusCode, String) {
        match rec.current_bans.lock().unwrap().get(&user_id) {
            Some(reason) => (
                StatusCode::OK,
                json!({
                    "reason": reason,
                    "user": { "id": user_id.to_string(), "username": "banned-member", "discriminator": "0" }
                }).to_string(),
            ),
            None => (StatusCode::NOT_FOUND, json!({"code": 10026, "message": "Unknown Ban"}).to_string()),
        }
    }

    async fn unban_member(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumPath((_guild_id, user_id)): AxumPath<(u64, u64)>,
        headers: HeaderMap,
    ) -> StatusCode {
        let reason = headers
            .get("x-audit-log-reason")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        rec.unban_calls.lock().unwrap().push((user_id, reason));
        StatusCode::NO_CONTENT
    }

    async fn get_audit_logs(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumQuery(params): AxumQuery<HashMap<String, String>>,
    ) -> (StatusCode, String) {
        let action_type = params
            .get("action_type")
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(0);
        let entries = match action_type {
            22 => rec.audit_log_ban_adds.lock().unwrap().clone(),
            23 => rec.audit_log_ban_removes.lock().unwrap().clone(),
            _ => vec![],
        };
        (
            StatusCode::OK,
            json!({
                "audit_log_entries": entries,
                "auto_moderation_rules": [],
                "application_commands": [],
                "guild_scheduled_events": [],
                "integrations": [],
                "threads": [],
                "users": [],
                "webhooks": []
            })
            .to_string(),
        )
    }

    async fn put_guild_commands(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
    ) -> (StatusCode, String) {
        if rec.fail_sync_guild_commands_500.load(Ordering::SeqCst) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "message": "Discord commands API failure" }).to_string(),
            );
        }
        (StatusCode::OK, "[]".to_string())
    }

    let mock_app = Router::new()
        .route("/api/v10/users/@me/channels", post(create_dm))
        .route("/api/v10/users/{user_id}", get(get_user))
        .route(
            "/api/v10/channels/{channel_id}",
            get(get_channel).patch(patch_channel),
        )
        .route(
            "/api/v10/channels/{channel_id}/messages",
            post(post_message),
        )
        .route(
            "/api/v10/channels/{channel_id}/messages/{message_id}",
            delete(delete_message),
        )
        .route(
            "/api/v10/guilds/{guild_id}/members/{user_id}",
            get(get_member).delete(kick_member),
        )
        .route(
            "/api/v10/guilds/{guild_id}/bans/{user_id}",
            get(get_ban).put(ban_member).delete(unban_member),
        )
        .route("/api/v10/guilds/{guild_id}/audit-logs", get(get_audit_logs))
        .route(
            "/api/v10/applications/{app_id}/guilds/{guild_id}/commands",
            put(put_guild_commands),
        )
        .route(
            "/api/v10/applications/{app_id}/commands",
            put(put_guild_commands),
        )
        .with_state(rec.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });
    (format!("http://{addr}"), rec, AbortOnDrop(handle))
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

async fn attach_mock_discord(
    state: &AppState,
    guild_id: u64,
    extra_members: &[(u64, &str, &[u64])],
) -> (DiscordHandle, Arc<MockDiscordRecorder>, AbortOnDrop) {
    let (proxy_url, rec, guard) = spawn_mock_discord_server(guild_id).await;
    let token: serenity::Token = "Bot.wave-c-test-token.placeholder".parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let http = Arc::new(
        HttpBuilder::new(token)
            .application_id(ApplicationId::new(BOT_UID))
            .client(client)
            .proxy(proxy_url)
            .ratelimiter_disabled(true)
            .build(),
    );
    let cache = Arc::new(Cache::default());

    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-wave-c-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    let mut guild = Guild::default();
    guild.id = GuildId::new(guild_id);
    guild.name = "Wave C Test Guild".parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);

    for r in [
        make_role(
            guild_id,
            guild_id,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        ),
        make_role(
            guild_id,
            ROLE_MEMBER,
            "Member",
            2,
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        ),
        make_role(
            guild_id,
            ROLE_MOD,
            "Moderator",
            10,
            Permissions::MODERATE_MEMBERS,
        ),
        make_role(
            guild_id,
            ROLE_ADMIN,
            "Admin",
            20,
            Permissions::ADMINISTRATOR,
        ),
        make_role(
            guild_id,
            ROLE_BOT,
            "WLM Bot",
            50,
            Permissions::ADMINISTRATOR,
        ),
    ] {
        guild.roles.insert(r);
    }

    guild.members.insert(make_member(
        guild_id,
        BOT_UID,
        "wlm-wave-c-bot",
        &[ROLE_BOT],
    ));
    guild
        .members
        .insert(make_member(guild_id, GUILD_OWNER_UID, "owner", &[]));
    guild
        .members
        .insert(make_member(guild_id, ADMIN_UID, "admin", &[ROLE_ADMIN]));
    guild
        .members
        .insert(make_member(guild_id, MOD_UID, "mod", &[ROLE_MOD]));
    for &(uid, uname, roles) in extra_members {
        guild
            .members
            .insert(make_member(guild_id, uid, uname, roles));
    }

    let deny_view_bits = Permissions::VIEW_CHANNEL.bits().to_string();
    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = json!([
        { "id": CH_GENERAL.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "general", "position": 1, "rate_limit_per_user": 0 },
        { "id": CH_OTHER.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "other", "position": 2, "rate_limit_per_user": 10 },
        { "id": CH_ALREADY_SLOW.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "already-slow", "position": 3, "rate_limit_per_user": 60 },
        {
            "id": CH_PRIVATE_STAFF.to_string(),
            "type": 0,
            "guild_id": guild_id.to_string(),
            "name": "staff-only",
            "position": 4,
            "rate_limit_per_user": 0,
            "permission_overwrites": [
                { "id": guild_id.to_string(), "type": 0, "allow": "0", "deny": deny_view_bits }
            ]
        },
        { "id": CH_EXEMPT.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "exempt-chat", "position": 5, "rate_limit_per_user": 0 },
        { "id": CH_MOD_LOG.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "mod-log", "position": 6, "rate_limit_per_user": 0 },
        { "id": CH_FLAG_ALERTS.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "flag-alerts", "position": 7, "rate_limit_per_user": 0 },
        { "id": CAT_EXEMPT.to_string(), "type": 4, "guild_id": guild_id.to_string(), "name": "ExemptCat", "position": 8 },
        { "id": CH_IN_EXEMPT_CAT.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "cat-child", "position": 9, "parent_id": CAT_EXEMPT.to_string(), "rate_limit_per_user": 0 }
    ]);
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    let handle = DiscordHandle {
        http: http.clone(),
        cache: cache.clone(),
    };
    state
        .mark_bot_ready("wlm-wave-c-bot".to_string(), BOT_UID, handle.clone())
        .await;
    (handle, rec, guard)
}

fn make_discord_message(
    guild_id: u64,
    channel_id: u64,
    msg_id: u64,
    author_id: u64,
    content: &str,
    extra: Value,
) -> Message {
    let mut obj = json!({
        "id": msg_id.to_string(),
        "channel_id": channel_id.to_string(),
        "guild_id": guild_id.to_string(),
        "author": {
            "id": author_id.to_string(),
            "username": format!("user_{author_id}"),
            "discriminator": "0",
            "bot": false
        },
        "content": content,
        "timestamp": "2026-12-07T12:00:00Z",
        "tts": false,
        "mention_everyone": false,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": [],
        "pinned": false,
        "type": 0
    });
    if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    serde_json::from_value(obj).expect("valid mock Discord Message JSON")
}

fn serenity_encoded_bytes(s: &str) -> usize {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                1
            } else {
                c.len_utf8() * 3
            }
        })
        .sum()
}

fn sample_flag_abuse_settings_input() -> SafetyFlagSettingsInput {
    SafetyFlagSettingsInput {
        daily_flag_cap: 5,
        velocity_escalation_enabled: true,
        velocity_window_minutes: 10,
        velocity_threshold: 2,
        velocity_distinct_reporters_min: 2,
        velocity_cooldown_minutes: 15,
        repeat_pattern_enabled: true,
        burst_window_minutes: 10,
        burst_threshold: 4,
        cross_channel_window_minutes: 15,
        cross_channel_threshold: 3,
        false_alarm_window_days: 7,
        false_alarm_threshold: 3,
        pattern_alert_cooldown_minutes: 30,
        auto_restrict_enabled: false,
        auto_restrict_false_alarm_threshold: 4,
        auto_restrict_burst_threshold: 5,
        auto_restrict_duration_hours: 24,
        default_manual_restriction_hours: 24,
        dm_on_restriction_change: false,
    }
}

#[tokio::test]
async fn mod13_audit_reason_clamping_unit_and_web_headers() {
    // Unit checks on shared helper and automod delegate.
    assert_eq!(
        truncate_discord_audit_reason("clean\0\r\n  reason\t\x07ok", 512),
        "clean reason ok"
    );
    assert_eq!(truncate_discord_audit_reason("anything", 0), "");

    let emoji_spam = "🍅".repeat(120);
    let clamped =
        truncate_discord_audit_reason(&emoji_spam, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
    assert!(!clamped.is_empty());
    assert!(clamped.ends_with("..."));
    assert!(serenity_encoded_bytes(&clamped) <= 512);
    assert_eq!(
        clamp_discord_audit_reason(&emoji_spam, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES),
        clamped
    );

    // End-to-end Web kick/ban/unban routes clamp `X-Audit-Log-Reason` <= 512 encoded bytes.
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_013u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Audit Header Guild", None, true)
        .await
        .unwrap();
    let (_handle, rec, _guard) =
        attach_mock_discord(&state, gid, &[(TARGET_A_UID, "target_a", &[ROLE_MEMBER])]).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "wc-mod13-admin", ADMIN_UID, true, true, true).await;
    let app = build_router(state);

    let huge_emoji_reason = format!("Spam {}", "🚨".repeat(110));

    let (kick_st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/members/{TARGET_A_UID}/kick"),
        &admin_cookie,
        Some(json!({ "reason": huge_emoji_reason, "dm_user": false })),
    )
    .await;
    assert_eq!(kick_st, StatusCode::OK);

    let (ban_st, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/members/{TARGET_A_UID}/ban"),
        &admin_cookie,
        Some(json!({ "reason": huge_emoji_reason, "dm_user": false })),
    )
    .await;
    assert_eq!(ban_st, StatusCode::OK);

    let (unban_st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/members/{TARGET_A_UID}/ban"),
        &admin_cookie,
        Some(json!({ "reason": huge_emoji_reason })),
    )
    .await;
    assert_eq!(unban_st, StatusCode::OK);

    let kick_hdr = rec.kick_reasons.lock().unwrap()[0]
        .clone()
        .expect("kick header present");
    let ban_hdr = rec.ban_reasons.lock().unwrap()[0]
        .clone()
        .expect("ban header present");
    let unban_hdr = rec.unban_calls.lock().unwrap()[0]
        .1
        .clone()
        .expect("unban header present");
    for (label, hdr) in [("kick", kick_hdr), ("ban", ban_hdr), ("unban", unban_hdr)] {
        assert!(
            !hdr.is_empty() && hdr.len() <= 512,
            "{label} X-Audit-Log-Reason header len {} exceeded 512 bytes: {hdr}",
            hdr.len()
        );
    }
}

#[tokio::test]
async fn mod07_mod10_flag_abuse_failover_velocity_dedup_and_cooldown_validation() {
    // MOD-10: cooldown < window must fail validation; cooldown >= window succeeds.
    let mut bad_settings = sample_flag_abuse_settings_input();
    bad_settings.velocity_window_minutes = 15;
    bad_settings.velocity_cooldown_minutes = 10;
    assert!(validate_settings_input(&bad_settings).is_err());

    let mut good_settings = sample_flag_abuse_settings_input();
    good_settings.velocity_window_minutes = 10;
    good_settings.velocity_cooldown_minutes = 10;
    assert!(validate_settings_input(&good_settings).is_ok());

    // MOD-10: union persisted + corroborating reporters so the same user is never double-counted.
    let dup_eval = evaluate_channel_velocity(&VelocityEvalInput {
        enabled: true,
        threshold: 2,
        distinct_reporters_min: 1,
        persisted_reporter_ids: vec![1001],
        corroborating_reporter_ids: vec![1001, 1001],
        has_recent_escalation: false,
        has_recent_red_flag: false,
    });
    assert!(
        dup_eval.is_none(),
        "same reporter in persisted and corroborating sets must not double-count"
    );

    let distinct_eval = evaluate_channel_velocity(&VelocityEvalInput {
        enabled: true,
        threshold: 2,
        distinct_reporters_min: 2,
        persisted_reporter_ids: vec![1001],
        corroborating_reporter_ids: vec![1001, 1002],
        has_recent_escalation: false,
        has_recent_red_flag: false,
    })
    .expect("two distinct reporters should trigger velocity escalation");
    assert_eq!(distinct_eval.total_count, 2);
    assert_eq!(distinct_eval.distinct_reporters, 2);

    // MOD-07 & MOD-10: #flag-alerts 403 fails over immediately to #mod-log, and escalation clears velocity attempts.
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_007u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Flag Abuse Guild", None, true)
        .await
        .unwrap();
    db_flag_abuse::upsert_settings(&pool, gid, &good_settings)
        .await
        .unwrap();

    let (handle, rec, _guard) = attach_mock_discord(&state, gid, &[]).await;
    rec.fail_flag_alerts_403.store(true, Ordering::SeqCst);

    // 1. Direct staff abuse card failover to #mod-log.
    let delivered = post_flag_abuse_staff_card(
        &handle.http,
        Some(&handle.cache),
        &state,
        GuildId::new(gid),
        ModLogCard::new("Test Abuse Alert", serenity::Color::ORANGE),
    )
    .await;
    assert_eq!(delivered.map(|(cid, _)| cid.get()), Some(CH_MOD_LOG));

    // 2. Velocity escalation failover + clearing `flag_channel_velocity_attempts`.
    rec.posted_messages.lock().unwrap().clear();
    let ch = GenericChannelId::new(CH_GENERAL);
    let warn_id = warnings::add_channel_warning(
        &pool,
        gid,
        CH_GENERAL,
        TARGET_A_UID,
        "First yellow flag",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    on_channel_flag_persisted(
        &handle.http,
        &handle.cache,
        &state,
        GuildId::new(gid),
        ch,
        TARGET_A_UID,
        FlagType::Yellow,
        Some(warn_id),
        false,
    )
    .await;
    on_dedup_blocked_yellow_attempt(
        &handle.http,
        &handle.cache,
        &state,
        GuildId::new(gid),
        ch,
        TARGET_B_UID,
    )
    .await;

    let posted = rec.posted_messages.lock().unwrap().clone();
    assert!(
        posted.iter().any(|(cid, _)| *cid == CH_MOD_LOG),
        "velocity escalation should fail over to #mod-log when #flag-alerts returns 403"
    );
    assert!(
        !state
            .flag_channel_velocity_attempts
            .contains_key(&(gid, CH_GENERAL)),
        "velocity escalation must clear in-memory channel velocity attempts"
    );
}

#[tokio::test]
async fn mod11_appeals_softban_and_non_primary_banned_member_guilds() {
    assert!(
        APPEALABLE_ACTIONS.contains(&"softban"),
        "softban must be an appealable moderation action"
    );

    let pool = test_pool().await;
    let guild_a = 1_660_000_000_000_000_111u64;
    let guild_b = 1_660_000_000_000_000_112u64;
    let guild_c = 1_660_000_000_000_000_113u64;

    let state = build_state(pool.clone(), guild_a);
    db::guilds::upsert_guild(&pool, guild_a, "Primary Guild A", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, guild_b, "Secondary Guild B", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, guild_c, "Unrelated Guild C", None, true)
        .await
        .unwrap();

    // Softban case in non-primary guild_b is appealable.
    let softban_case_id = db::moderation::record_case(
        &pool,
        guild_b,
        "softban",
        Some(TARGET_A_UID),
        None,
        MOD_UID,
        "Softbanned for spam links",
        "conduct",
        db::moderation::default_severity_weight("softban"),
        None,
    )
    .await
    .unwrap();

    let appeal = submit_appeal(
        &pool,
        guild_b,
        softban_case_id,
        TARGET_A_UID,
        "My account was compromised and has now been secured with 2FA.",
    )
    .await
    .expect("softban case must accept appeals");
    assert_eq!(appeal.case_id, softban_case_id);

    // Create a member session with guild_a membership, revoked guild_b membership, and no guild_c membership.
    let raw_sid = "wc-mod11-member-sess";
    let cookie = create_signed_member_session_cookie(&state, raw_sid, TARGET_A_UID, true).await;
    let hash = db::sessions::hash_session_token(raw_sid);
    db::sessions::upsert_session_guild_access(&pool, &hash, guild_a, false, false, false, true)
        .await
        .unwrap();
    db::sessions::record_session_guild_revocation(&pool, &hash, guild_b)
        .await
        .unwrap();

    let app = build_router(state);
    let (status, body) = send_json(&app, Method::GET, "/api/member/guilds", &cookie, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let guilds = body["guilds"].as_array().unwrap();
    let by_id: HashMap<&str, &Value> = guilds
        .iter()
        .map(|g| (g["guild_id"].as_str().unwrap(), g))
        .collect();

    assert!(by_id.contains_key(guild_a.to_string().as_str()));
    assert_eq!(by_id[guild_a.to_string().as_str()]["is_member"], true);

    let gb = by_id
        .get(guild_b.to_string().as_str())
        .expect("non-primary guild with appealable case must appear in /api/member/guilds");
    assert_eq!(gb["is_member"], false);
    assert_eq!(gb["has_appealable_cases"], true);
    assert!(gb["network_name"].is_null());
    assert_eq!(gb["share_tomato_economy"], false);

    assert!(
        !by_id.contains_key(guild_c.to_string().as_str()),
        "unrelated guild with neither membership nor appealable cases must be omitted"
    );
}

#[tokio::test]
async fn mod12_hyg07_raid_mode_slowmode_expiry_idempotency_and_overflow_batch() {
    // Pure helpers: expires_at enforcement & overflow flushing without dropping joiners.
    let now = Utc::now();
    let mut row = RaidModeRow::inactive_for(1);
    assert!(!is_raid_mode_effectively_active(&row, now));
    row.active = true;
    row.expires_at = Some((now - Duration::minutes(1)).to_rfc3339());
    assert!(
        !is_raid_mode_effectively_active(&row, now),
        "overdue raid mode must not be considered effectively active"
    );
    row.expires_at = Some((now + Duration::minutes(5)).to_rfc3339());
    assert!(is_raid_mode_effectively_active(&row, now));

    let mut pending = Vec::new();
    let mut flushed_batches = Vec::new();
    for i in 1..=105u64 {
        if let Some(batch) = push_raid_join_with_overflow(&mut pending, (i, 1_700_000_000), 50) {
            flushed_batches.push(batch);
        }
    }
    assert_eq!(flushed_batches.len(), 2);
    assert_eq!(flushed_batches[0].len(), 50);
    assert_eq!(flushed_batches[1].len(), 50);
    assert_eq!(pending.len(), 5, "zero joiners may be dropped on overflow");

    // End-to-end Raid Mode slowmode apply/restore + idempotent deactivation + opportunistic expiry audit.
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_012u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Raid Mode Guild", None, true)
        .await
        .unwrap();
    let (_handle, rec, _guard) = attach_mock_discord(&state, gid, &[]).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "wc-mod12-mod", MOD_UID, false, true, false).await;
    let app = build_router(state.clone());

    let (act_st, act_body) = send_json(
        &app,
        Method::POST,
        "/api/moderation/raid-mode/activate",
        &mod_cookie,
        Some(json!({
            "duration_minutes": 30,
            "reason": "Mass bot join wave",
            "slowmode_seconds": 30,
            "alert_on_join": true
        })),
    )
    .await;
    assert_eq!(act_st, StatusCode::OK, "{act_body}");
    assert_eq!(act_body["active"], true);
    assert_eq!(act_body["slowmode_seconds"], 30);

    let patched_on: HashMap<u64, u64> = rec
        .channel_patches
        .lock()
        .unwrap()
        .iter()
        .map(|(cid, body, _)| (*cid, body["rate_limit_per_user"].as_u64().unwrap()))
        .collect();
    assert_eq!(patched_on.get(&CH_GENERAL), Some(&30));
    assert_eq!(patched_on.get(&CH_OTHER), Some(&30));
    assert!(
        !patched_on.contains_key(&CH_ALREADY_SLOW),
        "must not weaken a channel already at stricter 60s slowmode"
    );
    assert!(
        !patched_on.contains_key(&CH_PRIVATE_STAFF),
        "must skip private staff-only channels"
    );
    assert!(
        !patched_on.contains_key(&CH_MOD_LOG),
        "must skip configured #mod-log channel"
    );
    assert!(
        !patched_on.contains_key(&CH_FLAG_ALERTS),
        "must skip configured #flag-alerts channel"
    );

    // Deactivate once: restores original slowmodes (CH_GENERAL -> 0, CH_OTHER -> 10).
    rec.channel_patches.lock().unwrap().clear();
    let (deact_st, deact_body) = send_json(
        &app,
        Method::POST,
        "/api/moderation/raid-mode/deactivate",
        &mod_cookie,
        Some(json!({ "reason": "Wave subsided" })),
    )
    .await;
    assert_eq!(deact_st, StatusCode::OK, "{deact_body}");
    assert_eq!(deact_body["active"], false);
    assert_eq!(deact_body["slowmode_seconds"], 0);

    let restored: HashMap<u64, u64> = rec
        .channel_patches
        .lock()
        .unwrap()
        .iter()
        .map(|(cid, body, _)| (*cid, body["rate_limit_per_user"].as_u64().unwrap()))
        .collect();
    assert_eq!(restored.get(&CH_GENERAL), Some(&0));
    assert_eq!(restored.get(&CH_OTHER), Some(&10));

    let audit_before_second: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'automod.raid_mode_deactivated'",
    )
    .bind(gid as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_before_second, 1);

    // Deactivate a SECOND time: must be idempotent (no spurious patches or duplicate audit rows).
    rec.channel_patches.lock().unwrap().clear();
    let second_deact = deactivate_raid_mode(&pool, gid).await.unwrap();
    assert!(!second_deact.was_active);
    let (deact2_st, _) = send_json(
        &app,
        Method::POST,
        "/api/moderation/raid-mode/deactivate",
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(deact2_st, StatusCode::OK);
    assert!(rec.channel_patches.lock().unwrap().is_empty());
    let audit_after_second: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'automod.raid_mode_deactivated'",
    )
    .bind(gid as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_after_second, 1);

    // Opportunistic expiry via GET /api/moderation/raid-mode records system audit entry (`HYG-03`).
    db_automod::activate_raid_mode(&pool, gid, MOD_UID, 15, Some("Expiry test"), 20, true)
        .await
        .unwrap();
    let past_iso = (Utc::now() - Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE raid_mode_state SET expires_at = $2 WHERE guild_id = $1")
        .bind(gid as i64)
        .bind(&past_iso)
        .execute(&pool)
        .await
        .unwrap();

    let (get_st, get_body) = send_json(
        &app,
        Method::GET,
        "/api/moderation/raid-mode",
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(get_st, StatusCode::OK);
    assert_eq!(get_body["active"], false);
    assert_eq!(get_body["slowmode_seconds"], 0);

    let expired_sys_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'automod.raid_mode_expired' AND source = 'system'",
    )
    .bind(gid as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(expired_sys_audits, 1);
}

#[tokio::test]
async fn mod14_void_case_and_overturn_appeal_sync_linked_warning_and_return_appeal() {
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_014u64;

    // 1. Voiding a warning case resolves the linked warning AND returns the auto-overturned appeal.
    let warn1_id = warnings::add_user_warning(
        &pool,
        gid,
        TARGET_A_UID,
        Some(CH_GENERAL),
        MOD_UID,
        "Mistaken yellow warning",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    let case1_id = db::moderation::record_action(
        &pool,
        gid,
        "warn_yellow",
        Some(TARGET_A_UID),
        Some(CH_GENERAL),
        MOD_UID,
        "Mistaken yellow warning",
    )
    .await
    .unwrap();
    let appeal1 = submit_appeal(
        &pool,
        gid,
        case1_id,
        TARGET_A_UID,
        "This warning was issued to the wrong person by mistake.",
    )
    .await
    .unwrap();

    let outcome = void_case_with_outcome(&pool, gid, case1_id, ADMIN_UID, "Confirmed wrong user")
        .await
        .unwrap();
    assert_eq!(outcome.resolved_warning_id, Some(warn1_id));
    let auto_appeal = outcome
        .auto_overturned_appeal
        .expect("pending appeal must be returned when auto-overturned by void");
    assert_eq!(auto_appeal.id, appeal1.id);
    assert_eq!(auto_appeal.status, "overturned");

    let warn1_row = warnings::get_warning_by_id(&pool, gid, warn1_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !warn1_row.is_active,
        "linked warning must be marked inactive after voiding its case"
    );

    // 2. Overturning a warning appeal also marks the linked warning inactive.
    let warn2_id = warnings::add_user_warning(
        &pool,
        gid,
        TARGET_B_UID,
        None,
        MOD_UID,
        "Red warning overturned on appeal",
        FlagType::Red,
    )
    .await
    .unwrap();
    let case2_id = db::moderation::record_action(
        &pool,
        gid,
        "warn_red",
        Some(TARGET_B_UID),
        None,
        MOD_UID,
        "Red warning overturned on appeal",
    )
    .await
    .unwrap();
    let appeal2 = submit_appeal(
        &pool,
        gid,
        case2_id,
        TARGET_B_UID,
        "Context shows this was quoting another message for a bug report.",
    )
    .await
    .unwrap();

    let resolved = resolve_appeal(
        &pool,
        gid,
        appeal2.id,
        ADMIN_UID,
        "overturned",
        "Verified full channel context",
    )
    .await
    .unwrap();
    assert_eq!(resolved.status, "overturned");

    let warn2_row = warnings::get_warning_by_id(&pool, gid, warn2_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !warn2_row.is_active,
        "linked warning must be marked inactive when its appeal is overturned"
    );
}

#[tokio::test]
async fn mod17_automod_skips_embed_unfurls_and_resolves_uncached_thread_exemptions() {
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_017u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Automod MOD-17 Guild", None, true)
        .await
        .unwrap();
    let (handle, rec, _guard) =
        attach_mock_discord(&state, gid, &[(TARGET_A_UID, "target_a", &[ROLE_MEMBER])]).await;

    db_automod::create_rule(
        &pool,
        gid,
        ADMIN_UID,
        &AutomodRuleInput {
            name: "Block badword".to_string(),
            rule_type: "keyword".to_string(),
            pattern: "forbiddenphrase".to_string(),
            config_json: json!({}),
            tier: "soft".to_string(),
            action: "warn".to_string(),
            action_duration_minutes: None,
            track: "content".to_string(),
            exempt_channel_ids: vec![CH_EXEMPT.to_string(), CAT_EXEMPT.to_string()],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();
    invalidate_automod_rules_cache(gid);

    // 1. Embed unfurl (is_edit = true, edited_timestamp = null) MUST be skipped.
    let unfurl_msg = make_discord_message(
        gid,
        CH_GENERAL,
        1_668_000_000_000_000_001,
        TARGET_A_UID,
        "https://example.com forbiddenphrase",
        json!({ "edited_timestamp": null }),
    );
    assert!(
        !evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &unfurl_msg,
            &state,
            true
        )
        .await,
        "embed unfurl update without edited_timestamp must be skipped"
    );
    assert_eq!(rec.deleted_messages.load(Ordering::SeqCst), 0);

    // 2. Genuine user edit (edited_timestamp = Some) MUST be evaluated and deleted.
    let real_edit_msg = make_discord_message(
        gid,
        CH_GENERAL,
        1_668_000_000_000_000_002,
        TARGET_A_UID,
        "edited forbiddenphrase",
        json!({ "edited_timestamp": "2026-12-07T12:01:00Z" }),
    );
    assert!(
        evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &real_edit_msg,
            &state,
            true
        )
        .await,
        "genuine user edit with edited_timestamp must enforce"
    );
    assert_eq!(rec.deleted_messages.load(Ordering::SeqCst), 1);

    // 3. Uncached thread under exempt parent channel resolves via REST and skips enforcement.
    let thread_exempt_parent = make_discord_message(
        gid,
        TH_UNCACHED_EXEMPT_PARENT,
        1_668_000_000_000_000_003,
        TARGET_A_UID,
        "forbiddenphrase inside uncached exempt-parent thread",
        json!({}),
    );
    assert!(
        !evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &thread_exempt_parent,
            &state,
            false
        )
        .await
    );

    // 4. Uncached thread whose parent channel sits in exempt category skips enforcement.
    let thread_exempt_cat = make_discord_message(
        gid,
        TH_UNCACHED_EXEMPT_CAT,
        1_668_000_000_000_000_004,
        TARGET_A_UID,
        "forbiddenphrase inside uncached exempt-category thread",
        json!({}),
    );
    assert!(
        !evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &thread_exempt_cat,
            &state,
            false
        )
        .await
    );

    // 5. Uncached thread whose REST lookup fails (HTTP 500) fails closed.
    let thread_rest_fail = make_discord_message(
        gid,
        TH_UNCACHED_ERROR_500,
        1_668_000_000_000_000_005,
        TARGET_A_UID,
        "forbiddenphrase when REST fails",
        json!({}),
    );
    assert!(
        !evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &thread_rest_fail,
            &state,
            false
        )
        .await
    );
    assert_eq!(rec.deleted_messages.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn mod18_warnings_api_blocks_bot_owners_and_validates_external_users() {
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_018u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Warnings Guard Guild", None, true)
        .await
        .unwrap();
    let (_handle, _rec, _guard) = attach_mock_discord(&state, gid, &[]).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "wc-mod18-admin", ADMIN_UID, true, true, true).await;
    let app = build_router(state);

    // Bot Owner rejected unconditionally (403) even when not a member of the guild.
    let (owner_st, _) = send_json(
        &app,
        Method::POST,
        "/api/warnings",
        &admin_cookie,
        Some(json!({
            "user_id": BOT_OWNER_UID.to_string(),
            "severity": "yellow",
            "reason": "Testing owner guard",
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(owner_st, StatusCode::FORBIDDEN);

    // External non-member bot rejected (400) via Discord Users API lookup.
    let (bot_st, _) = send_json(
        &app,
        Method::POST,
        "/api/warnings",
        &admin_cookie,
        Some(json!({
            "user_id": EXTERNAL_BOT_UID.to_string(),
            "severity": "yellow",
            "reason": "Testing external bot rejection",
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(bot_st, StatusCode::BAD_REQUEST);

    // Nonexistent user ID rejected (400) via Discord Users API 404.
    let (unknown_st, _) = send_json(
        &app,
        Method::POST,
        "/api/warnings",
        &admin_cookie,
        Some(json!({
            "user_id": UNKNOWN_UID.to_string(),
            "severity": "yellow",
            "reason": "Testing invalid ID rejection",
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(unknown_st, StatusCode::BAD_REQUEST);

    // Real external human user succeeds (200).
    let (human_st, human_body) = send_json(
        &app,
        Method::POST,
        "/api/warnings",
        &admin_cookie,
        Some(json!({
            "user_id": EXTERNAL_HUMAN_UID.to_string(),
            "severity": "yellow",
            "reason": "Warning departed human member",
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(human_st, StatusCode::OK, "{human_body}");
    assert!(human_body["id"].as_i64().unwrap_or(0) > 0);
}

#[tokio::test]
async fn mod19_hyg03_temp_ban_expiry_checks_audit_log_and_records_system_audit() {
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_019u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Temp Ban Audit Guild", None, true)
        .await
        .unwrap();
    let (_handle, rec, _guard) = attach_mock_discord(&state, gid, &[]).await;

    let tb_superseded = create_temp_ban(
        &pool,
        gid,
        TARGET_A_UID,
        None,
        MOD_UID,
        "Initial 1-day temp ban",
        60,
    )
    .await
    .unwrap();
    let tb_normal = create_temp_ban(
        &pool,
        gid,
        TARGET_B_UID,
        None,
        MOD_UID,
        "Normal expiring temp ban",
        60,
    )
    .await
    .unwrap();

    let tb_unverified = create_temp_ban(
        &pool,
        gid,
        EXTERNAL_HUMAN_UID,
        None,
        MOD_UID,
        "No available audit history",
        60,
    )
    .await
    .unwrap();

    // Legacy unmarked bans need both a matching current ban and corroborating audit history.
    rec.current_bans.lock().unwrap().extend([
        (TARGET_A_UID, tb_superseded.reason.clone()),
        (TARGET_B_UID, tb_normal.reason.clone()),
        (EXTERNAL_HUMAN_UID, tb_unverified.reason.clone()),
    ]);
    let created_dt = Utc::now() - Duration::hours(2);
    let created_iso = created_dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let expired_iso = (Utc::now() - Duration::minutes(10))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE temp_bans SET created_at = $2, expires_at = $3 WHERE id IN ($1, $4, $5)")
        .bind(tb_superseded.id)
        .bind(&created_iso)
        .bind(&expired_iso)
        .bind(tb_normal.id)
        .bind(tb_unverified.id)
        .execute(&pool)
        .await
        .unwrap();

    // Discord's audit history distinguishes a newer native ban even when its reason was reused.
    let newer_ban_unix = (created_dt + Duration::hours(1)).timestamp();
    let newer_entry_id = snowflake_for_unix_secs(newer_ban_unix, 42);
    rec.audit_log_ban_adds.lock().unwrap().push(json!({
        "id": newer_entry_id.to_string(),
        "action_type": 22,
        "user_id": ADMIN_UID.to_string(),
        "target_id": TARGET_A_UID.to_string(),
        "reason": tb_superseded.reason,
        "changes": []
    }));
    rec.audit_log_ban_adds.lock().unwrap().push(json!({
        "id": snowflake_for_unix_secs(created_dt.timestamp(), 1).to_string(),
        "action_type": 22,
        "user_id": BOT_UID.to_string(),
        "target_id": TARGET_B_UID.to_string(),
        "reason": tb_normal.reason,
        "changes": []
    }));

    // Wait for both system audit records and for the unverified ban to enter retry backoff.
    spawn_temp_ban_expiry_task(state.clone());
    for _ in 0..60 {
        let complete: bool = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action IN ('moderation.temp_ban_superseded', 'moderation.temp_ban_expired')) = 2
                AND EXISTS (SELECT 1 FROM temp_bans WHERE id = $2 AND lifted_at IS NULL AND retry_count > 0)",
        )
        .bind(gid as i64)
        .bind(tb_unverified.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        if complete {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }
    state.shutdown.cancel();
    let deferred: bool = sqlx::query_scalar(
        "SELECT lifted_at IS NULL AND retry_count > 0 AND next_retry_at IS NOT NULL FROM temp_bans WHERE id = $1"
    ).bind(tb_unverified.id).fetch_one(&pool).await.unwrap();
    assert!(
        deferred,
        "a current ban without attributable audit history must be deferred"
    );

    // TARGET_A_UID must NOT have been unbanned; TARGET_B_UID MUST have been unbanned.
    let unbanned_ids: Vec<u64> = rec
        .unban_calls
        .lock()
        .unwrap()
        .iter()
        .map(|(uid, _)| *uid)
        .collect();
    assert!(
        !unbanned_ids.contains(&TARGET_A_UID),
        "temp-ban expiry must skip remove_ban when Discord Audit Log shows a newer ban"
    );
    assert!(
        unbanned_ids.contains(&TARGET_B_UID),
        "normal expired temp-ban must execute remove_ban"
    );
    assert!(!unbanned_ids.contains(&EXTERNAL_HUMAN_UID));

    let superseded_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'moderation.temp_ban_superseded' AND source = 'system'",
    )
    .bind(gid as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(superseded_audits, 1);

    let expired_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'moderation.temp_ban_expired' AND source = 'system'",
    )
    .bind(gid as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(expired_audits, 1);
}

#[tokio::test]
async fn hyg08_sync_commands_propagates_clear_guild_override_failure() {
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_008u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Sync Fail Guild", None, true)
        .await
        .unwrap();
    let (_handle, rec, _guard) = attach_mock_discord(&state, gid, &[]).await;
    rec.fail_sync_guild_commands_500
        .store(true, Ordering::SeqCst);

    let admin_cookie =
        create_signed_session_cookie(&state, "wc-hyg08-admin", ADMIN_UID, true, true, true).await;
    let app = build_router(state);

    let (status, _) = send_json(
        &app,
        Method::POST,
        "/api/actions/sync-commands",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_GATEWAY,
        "clearing legacy guild command overrides failure must return 502 instead of false success"
    );

    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'config.commands_synced'",
    )
    .bind(gid as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        audit_count, 0,
        "failed command sync must not write a false success audit row"
    );
}

#[test]
fn hyg09_staff_commands_omit_restrictive_default_member_permissions() {
    let cmds = all_commands();

    for slash_name in ["status", "locks"] {
        let cmd = cmds
            .iter()
            .find(|c| c.slash_action.is_some() && &*c.name == slash_name)
            .unwrap_or_else(|| panic!("Missing /{slash_name} command"));
        assert!(
            cmd.default_member_permissions.is_empty(),
            "/{slash_name} must not gate Discord visibility on default_member_permissions so custom flag_moderator_role_ids staff can invoke it"
        );
    }

    for menu_name in [
        "📋 Staff Dossier",
        "⚠️ Quick Warn",
        "📝 Add Staff Note",
        "🚨 Warn & Log Message",
    ] {
        let cmd = cmds
            .iter()
            .find(|c| c.context_menu_name.as_deref() == Some(menu_name))
            .unwrap_or_else(|| panic!("Missing context menu `{menu_name}`"));
        assert!(
            cmd.default_member_permissions.is_empty(),
            "context menu `{menu_name}` must not gate Discord visibility on default_member_permissions"
        );
    }
}

#[tokio::test]
async fn hyg11_automod_kick_and_ban_revoke_guild_user_sessions() {
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_011u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Automod Session Revoke Guild", None, true)
        .await
        .unwrap();
    let (handle, _rec, _guard) = attach_mock_discord(
        &state,
        gid,
        &[
            (TARGET_A_UID, "kick_target", &[ROLE_MEMBER]),
            (TARGET_B_UID, "ban_target", &[ROLE_MEMBER]),
        ],
    )
    .await;

    db_automod::create_rule(
        &pool,
        gid,
        ADMIN_UID,
        &AutomodRuleInput {
            name: "Auto Kick".to_string(),
            rule_type: "keyword".to_string(),
            pattern: "triggerkicknow".to_string(),
            config_json: json!({}),
            tier: "enforce".to_string(),
            action: "kick".to_string(),
            action_duration_minutes: None,
            track: "conduct".to_string(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();
    db_automod::create_rule(
        &pool,
        gid,
        ADMIN_UID,
        &AutomodRuleInput {
            name: "Auto Ban".to_string(),
            rule_type: "keyword".to_string(),
            pattern: "triggerbannow".to_string(),
            config_json: json!({}),
            tier: "enforce".to_string(),
            action: "ban".to_string(),
            action_duration_minutes: None,
            track: "conduct".to_string(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();
    invalidate_automod_rules_cache(gid);

    let kick_sid = "wc-hyg11-kick-sess";
    let ban_sid = "wc-hyg11-ban-sess";
    let _ = create_signed_member_session_cookie(&state, kick_sid, TARGET_A_UID, true).await;
    let _ = create_signed_member_session_cookie(&state, ban_sid, TARGET_B_UID, true).await;
    let kick_hash = db::sessions::hash_session_token(kick_sid);
    let ban_hash = db::sessions::hash_session_token(ban_sid);
    db::sessions::upsert_session_guild_access(&pool, &kick_hash, gid, false, false, false, true)
        .await
        .unwrap();
    db::sessions::upsert_session_guild_access(&pool, &ban_hash, gid, false, false, false, true)
        .await
        .unwrap();

    let kick_msg = make_discord_message(
        gid,
        CH_GENERAL,
        1_668_000_000_000_000_101,
        TARGET_A_UID,
        "please triggerkicknow",
        json!({}),
    );
    assert!(
        evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &kick_msg,
            &state,
            false
        )
        .await
    );

    let ban_msg = make_discord_message(
        gid,
        CH_GENERAL,
        1_668_000_000_000_000_102,
        TARGET_B_UID,
        "please triggerbannow",
        json!({}),
    );
    assert!(
        evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &ban_msg,
            &state,
            false
        )
        .await
    );

    // Both targets must have their session revoked for this guild synchronously.
    let kick_revoked = db::sessions::list_revoked_guilds_for_session(&pool, &kick_hash, &[gid])
        .await
        .unwrap();
    let ban_revoked = db::sessions::list_revoked_guilds_for_session(&pool, &ban_hash, &[gid])
        .await
        .unwrap();
    assert!(
        kick_revoked.contains(&gid),
        "automod kick must revoke guild web sessions synchronously"
    );
    assert!(
        ban_revoked.contains(&gid),
        "automod ban must revoke guild web sessions synchronously"
    );
}

#[tokio::test]
async fn temp_ban_case_finalization_failure_keeps_the_matching_expiry_on_restart() {
    let pool = test_pool().await;
    let gid = 1_660_000_000_000_000_041u64;
    let state = build_state(pool.clone(), gid);
    db::guilds::upsert_guild(&pool, gid, "Pending Temp Ban", None, true)
        .await
        .unwrap();
    let (_handle, rec, _guard) =
        attach_mock_discord(&state, gid, &[(TARGET_A_UID, "target_a", &[ROLE_MEMBER])]).await;
    let cookie =
        create_signed_session_cookie(&state, "pending-temp-ban", ADMIN_UID, true, true, true).await;
    let app = build_router(state.clone());
    // Fail only the post-Discord case update. The prepared timer and case must survive.
    sqlx::raw_sql(
        "CREATE FUNCTION fail_case_finalization() RETURNS trigger AS $$
          BEGIN RAISE EXCEPTION 'synthetic failure'; END $$ LANGUAGE plpgsql;
         CREATE TRIGGER fail_case_finalization BEFORE UPDATE ON moderation_logs
          FOR EACH ROW WHEN (OLD.action='tempban_pending' AND NEW.action='tempban')
          EXECUTE FUNCTION fail_case_finalization();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, response) = send_json(
        &app,
        Method::POST,
        &format!("/api/members/{TARGET_A_UID}/ban"),
        &cookie,
        Some(json!({"reason":"Test case","dm_user":false,"duration_minutes":5})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let cid = response["case_id"].as_i64().unwrap();
    assert!(response["temp_ban_warning"].is_string());
    assert!(response["temp_ban_expires_at"].is_string());
    assert_eq!(rec.ban_reasons.lock().unwrap().len(), 1);
    let timer = db::moderation_cases::get_active_temp_ban(&pool, gid, TARGET_A_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(timer.case_id, Some(cid));
    sqlx::query("DROP TRIGGER fail_case_finalization ON moderation_logs")
        .execute(&pool)
        .await
        .unwrap();
    rec.current_bans.lock().unwrap().insert(
        TARGET_A_UID,
        format!("[WLM temporary case {cid}] Test case"),
    );
    sqlx::query("UPDATE temp_bans SET created_at='2020-01-01T00:00:00Z',expires_at='2020-01-01T00:05:00Z' WHERE id=$1")
        .bind(timer.id).execute(&pool).await.unwrap();
    spawn_temp_ban_expiry_task(state.clone());
    for _ in 0..60 {
        if db::moderation_cases::get_active_temp_ban(&pool, gid, TARGET_A_UID)
            .await
            .unwrap()
            .is_none()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    state.shutdown.cancel();
    let action: String = sqlx::query_scalar("SELECT action FROM moderation_logs WHERE id=$1")
        .bind(cid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(action, "tempban");
    assert_eq!(rec.unban_calls.lock().unwrap().len(), 1);
    assert_eq!(rec.unban_calls.lock().unwrap()[0].0, TARGET_A_UID);
}
