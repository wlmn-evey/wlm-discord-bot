mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{delete, get, post, put};
use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::Message;
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{GenericChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{AbortOnDrop, create_signed_session_cookie, test_pool};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::bot::automod::engine::{
    MessageEvalContext, evaluate_rules, normalize_content, should_record_spam_sample,
};
use wlm_discord_bot::bot::automod::{
    self as bot_automod, build_automod_inspection_content,
    evaluate_and_enforce_message_with_handles, get_cached_enabled_rules,
    invalidate_automod_rules_cache,
};
use wlm_discord_bot::bot::flag::{
    self as bot_flag, CooldownBlock, MemberFlagPrecheck, acquire_member_flag_submission,
    check_member_daily_cap, check_user_flag_cooldown_window, claim_member_flag_cooldown,
    peek_member_flag_cooldown,
};
use wlm_discord_bot::bot::flag_abuse::{
    self as bot_flag_abuse, RESTRICTED_RED_ATTEMPT_COOLDOWN, check_active_restriction_for_member,
    compute_effective_window_since, on_channel_flag_persisted, on_channel_flag_resolved,
    on_dedup_blocked_yellow_attempt, record_restricted_red_attempt,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::ask_mod::settings::{self as ask_mod_settings, AskModSettingsUpdate};
use wlm_discord_bot::db::automod::{self as db_automod, AutomodRuleInput, AutomodRuleRow};
use wlm_discord_bot::db::flag_abuse::{
    self as db_flag_abuse, EVENT_CHANNEL_VELOCITY, EVENT_MEMBER_FALSE_ALARM, NewFlagRestriction,
    SOURCE_AUTO_BURST, SOURCE_AUTO_FALSE_ALARM, SOURCE_MANUAL, SafetyFlagSettingsInput,
};
use wlm_discord_bot::db::moderation::ModerationLogFilter;
use wlm_discord_bot::db::warnings::{self, FlagType};
use wlm_discord_bot::state::{AppState, DiscordHandle};

const BOT_UID: u64 = 1_551_000_000_000_000_001;
const BOT_OWNER_UID: u64 = 1_551_000_000_000_000_002;
const GUILD_OWNER_UID: u64 = 1_551_000_000_000_000_003;
const ADMIN_UID: u64 = 1_551_000_000_000_000_004;
const MOD_UID: u64 = 1_551_000_000_000_000_005;

const ROLE_BOT: u64 = 1_552_000_000_000_000_050;
const ROLE_ADMIN: u64 = 1_552_000_000_000_000_040;
const ROLE_MOD: u64 = 1_552_000_000_000_000_030;
const ROLE_EXEMPT: u64 = 1_552_000_000_000_000_010;
const ROLE_MEMBER: u64 = 1_552_000_000_000_000_005;

const CH_GENERAL: u64 = 1_553_000_000_000_000_001;
const CH_EXEMPT: u64 = 1_553_000_000_000_000_002;
const CH_OTHER: u64 = 1_553_000_000_000_000_003;
const CH_MOD_LOG: u64 = 1_553_000_000_000_000_010;
const CH_FLAG_ALERTS: u64 = 1_553_000_000_000_000_011;
const CAT_EXEMPT: u64 = 1_553_000_000_000_000_090;
const CH_IN_EXEMPT_CAT: u64 = 1_553_000_000_000_000_091;

fn build_state(pool: sqlx::PgPool, guild_id: u64) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), ROLE_MOD.to_string());
    env.insert("MOD_LOG_CHANNEL_ID".into(), CH_MOD_LOG.to_string());
    env.insert("FLAG_ALERT_CHANNEL_ID".into(), CH_FLAG_ALERTS.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-b-flags-automod-session-secret-0123456789abcdef012345".into(),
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

#[derive(Default)]
struct MockDiscordRecorder {
    deleted_messages: AtomicUsize,
    kick_calls: AtomicUsize,
    ban_calls: AtomicUsize,
    dm_calls: AtomicUsize,
    dm_delay_ms: AtomicUsize,
    kick_404_after_first: bool,
    posted_messages: Mutex<Vec<(u64, String)>>,
    guild_id: u64,
}

async fn spawn_mock_discord_server(
    guild_id: u64,
    kick_404_after_first: bool,
    dm_delay_ms: usize,
) -> (String, Arc<MockDiscordRecorder>, AbortOnDrop) {
    let rec = Arc::new(MockDiscordRecorder {
        kick_404_after_first,
        dm_delay_ms: AtomicUsize::new(dm_delay_ms),
        guild_id,
        ..Default::default()
    });

    async fn create_dm(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
    ) -> (StatusCode, String) {
        let delay = rec.dm_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(StdDuration::from_millis(delay as u64)).await;
        }
        rec.dm_calls.fetch_add(1, Ordering::SeqCst);
        (
            StatusCode::OK,
            json!({
                "id": "1559000000000000001",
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
        rec.posted_messages.lock().unwrap().push((channel_id, body));
        (
            StatusCode::OK,
            json!({
                "id": "1559000000000000100",
                "channel_id": channel_id.to_string(),
                "author": {
                    "id": BOT_UID.to_string(),
                    "username": "wlm-bot",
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

    async fn get_member(
        AxumPath((_guild_id, user_id)): AxumPath<(u64, u64)>,
    ) -> (StatusCode, String) {
        (
            StatusCode::OK,
            json!({
                "user": {
                    "id": user_id.to_string(),
                    "username": format!("member_{user_id}"),
                    "discriminator": "0",
                    "bot": false
                },
                "roles": [ROLE_MEMBER.to_string()],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0
            })
            .to_string(),
        )
    }

    async fn kick_member(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
    ) -> (StatusCode, String) {
        let prev = rec.kick_calls.fetch_add(1, Ordering::SeqCst);
        if rec.kick_404_after_first && prev >= 1 {
            return (
                StatusCode::NOT_FOUND,
                json!({ "code": 10007, "message": "Unknown Member" }).to_string(),
            );
        }
        // Small delay so concurrent tasks genuinely race if not serialized.
        tokio::time::sleep(StdDuration::from_millis(30)).await;
        (StatusCode::NO_CONTENT, String::new())
    }

    async fn ban_member(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
    ) -> (StatusCode, String) {
        rec.ban_calls.fetch_add(1, Ordering::SeqCst);
        (StatusCode::NO_CONTENT, String::new())
    }

    async fn get_channel(
        AxumState(rec): AxumState<Arc<MockDiscordRecorder>>,
        AxumPath(channel_id): AxumPath<u64>,
    ) -> (StatusCode, String) {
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

    let mock_app = Router::new()
        .route("/api/v10/users/@me/channels", post(create_dm))
        .route("/api/v10/channels/{channel_id}", get(get_channel))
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
        .route("/api/v10/guilds/{guild_id}/bans/{user_id}", put(ban_member))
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
    kick_404_after_first: bool,
    dm_delay_ms: usize,
) -> (DiscordHandle, Arc<MockDiscordRecorder>, AbortOnDrop) {
    let (proxy_url, rec, guard) =
        spawn_mock_discord_server(guild_id, kick_404_after_first, dm_delay_ms).await;
    let token: serenity::Token = "Bot.wave-b-test-token.placeholder".parse().unwrap();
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
        "username": "wlm-wave-b-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    let mut guild = Guild::default();
    guild.id = GuildId::new(guild_id);
    guild.name = "Wave B Test Guild".parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);

    for r in [
        make_role(
            guild_id,
            guild_id,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL,
        ),
        make_role(
            guild_id,
            ROLE_MEMBER,
            "Member",
            2,
            Permissions::SEND_MESSAGES,
        ),
        make_role(
            guild_id,
            ROLE_EXEMPT,
            "ExemptVIP",
            3,
            Permissions::SEND_MESSAGES,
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
        "wlm-wave-b-bot",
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

    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = json!([
        { "id": CH_GENERAL.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "general", "position": 1 },
        { "id": CH_EXEMPT.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "bot-commands", "position": 2 },
        { "id": CH_OTHER.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "other", "position": 3 },
        { "id": CH_MOD_LOG.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "mod-log", "position": 4 },
        { "id": CH_FLAG_ALERTS.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "flag-alerts", "position": 5 },
        { "id": CAT_EXEMPT.to_string(), "type": 4, "guild_id": guild_id.to_string(), "name": "ExemptCat", "position": 6 },
        { "id": CH_IN_EXEMPT_CAT.to_string(), "type": 0, "guild_id": guild_id.to_string(), "name": "cat-child", "position": 7, "parent_id": CAT_EXEMPT.to_string() }
    ]);
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    let handle = DiscordHandle {
        http: http.clone(),
        cache: cache.clone(),
    };
    state
        .mark_bot_ready("wlm-wave-b-bot".to_string(), BOT_UID, handle.clone())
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
            "username": format!("member_{author_id}"),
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

fn sample_rule(rule_type: &str, pattern: &str, config: Value) -> AutomodRuleRow {
    AutomodRuleRow {
        id: 1,
        guild_id: 1,
        name: "Test Rule".to_string(),
        rule_type: rule_type.to_string(),
        pattern: pattern.to_string(),
        config_json: config.to_string(),
        tier: "enforce".to_string(),
        action: "warn".to_string(),
        action_duration_minutes: None,
        track: "content".to_string(),
        exempt_channel_ids: "[]".to_string(),
        exempt_role_ids: "[]".to_string(),
        enabled: true,
        hit_count: 0,
        last_triggered_at: None,
        created_by: 1,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

// ── [MOD-04] False-Alarm Backlog Lockout & Infinite Re-Lock Watermark ───────

#[tokio::test]
async fn mod04_false_alarm_backlog_and_post_restriction_watermark() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_560_000_000_000_000_001;
    let state = build_state(pool.clone(), guild_id);
    let member_backlog: u64 = 1_560_000_000_000_100_001;
    let member_relock: u64 = 1_560_000_000_000_100_002;
    let member_burst: u64 = 1_560_000_000_000_100_003;

    let (handle, _rec, _guard) = attach_mock_discord(
        &state,
        guild_id,
        &[
            (member_backlog, "backlog_user", &[ROLE_MEMBER]),
            (member_relock, "relock_user", &[ROLE_MEMBER]),
            (member_burst, "burst_user", &[ROLE_MEMBER]),
        ],
        false,
        0,
    )
    .await;

    // 1. Backlog lockout test: 5 flags created 60 days ago (outside 14d false_alarm_window_days),
    //    all resolved TODAY as false_alarm -> MUST NOT auto-restrict or emit pattern alert!
    let sixty_days_ago = (Utc::now() - Duration::days(60))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for i in 1..=5 {
        let fid = warnings::add_channel_warning(
            &pool,
            guild_id,
            CH_GENERAL,
            member_backlog,
            &format!("Old backlog flag #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE warnings SET created_at = $1 WHERE id = $2")
            .bind(&sixty_days_ago)
            .bind(fid)
            .execute(&pool)
            .await
            .unwrap();
        warnings::resolve_warning_with_outcome(
            &pool,
            guild_id,
            fid,
            MOD_UID,
            Some("Backlog cleanup"),
            Some("false_alarm"),
        )
        .await
        .unwrap();
        let row = warnings::get_warning_by_id(&pool, guild_id, fid)
            .await
            .unwrap()
            .unwrap();
        on_channel_flag_resolved(&state, guild_id, &row, Some("false_alarm")).await;
    }

    let recent_fa = db_flag_abuse::list_reporter_recent_false_alarms(
        &pool,
        guild_id,
        member_backlog,
        Utc::now() - Duration::days(14),
    )
    .await
    .unwrap();
    assert!(
        recent_fa.is_empty(),
        "list_reporter_recent_false_alarms must filter on created_at, not resolved_at"
    );
    assert!(
        db_flag_abuse::get_active_restriction(&pool, guild_id, member_backlog)
            .await
            .unwrap()
            .is_none(),
        "resolving a 60-day-old backlog must NOT retroactively auto-restrict the member"
    );

    // 2. False-alarm re-lock loop fix: 5 recent false alarms trigger restriction -> staff lifts
    //    it early -> 1 new borderline false alarm MUST NOT re-count the 5 pre-restriction flags!
    let two_hours_ago = (Utc::now() - Duration::hours(2))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for i in 1..=5 {
        let fid = warnings::add_channel_warning(
            &pool,
            guild_id,
            CH_GENERAL,
            member_relock,
            &format!("Round 1 false alarm #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE warnings SET created_at = $1 WHERE id = $2")
            .bind(&two_hours_ago)
            .bind(fid)
            .execute(&pool)
            .await
            .unwrap();
        warnings::resolve_warning_with_outcome(
            &pool,
            guild_id,
            fid,
            MOD_UID,
            Some("False alarm"),
            Some("false_alarm"),
        )
        .await
        .unwrap();
        let row = warnings::get_warning_by_id(&pool, guild_id, fid)
            .await
            .unwrap()
            .unwrap();
        on_channel_flag_resolved(&state, guild_id, &row, Some("false_alarm")).await;
    }
    let first_restriction = db_flag_abuse::get_active_restriction(&pool, guild_id, member_relock)
        .await
        .unwrap()
        .expect("5 recent false alarms must trigger initial auto-restriction");
    assert_eq!(first_restriction.source, SOURCE_AUTO_FALSE_ALARM);

    // Backdate restriction creation to 1 hour ago and lift it early.
    let one_hour_ago = (Utc::now() - Duration::hours(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE safety_flag_restrictions SET created_at = $1 WHERE id = $2")
        .bind(&one_hour_ago)
        .bind(first_restriction.id)
        .execute(&pool)
        .await
        .unwrap();
    db_flag_abuse::lift_active_restriction(
        &pool,
        guild_id,
        member_relock,
        MOD_UID,
        "Lifted early after review",
    )
    .await
    .unwrap();

    // Now resolve 1 single new post-restriction flag as false_alarm -> count since watermark is 1 (< 5).
    let post_lift_fid = warnings::add_channel_warning(
        &pool,
        guild_id,
        CH_GENERAL,
        member_relock,
        "Single post-lift borderline flag",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    warnings::resolve_warning_with_outcome(
        &pool,
        guild_id,
        post_lift_fid,
        MOD_UID,
        Some("Borderline false alarm"),
        Some("false_alarm"),
    )
    .await
    .unwrap();
    let post_lift_row = warnings::get_warning_by_id(&pool, guild_id, post_lift_fid)
        .await
        .unwrap()
        .unwrap();
    on_channel_flag_resolved(&state, guild_id, &post_lift_row, Some("false_alarm")).await;

    assert!(
        db_flag_abuse::get_active_restriction(&pool, guild_id, member_relock)
            .await
            .unwrap()
            .is_none(),
        "1 new false alarm after a lifted restriction must NOT re-trigger auto-restriction from pre-restriction flags"
    );

    // Also verify pure watermark helper handles same-second precision cleanly.
    let t = Utc::now();
    let eff = compute_effective_window_since(t - Duration::days(14), Some(t));
    assert_eq!(eff, t + Duration::seconds(1));

    // 3. Burst auto-restriction re-lock loop fix (including same-second restriction creation):
    //    5 burst flags at `ten_mins_ago` + served/lifted restriction created at `ten_mins_ago`
    //    -> 1 new flag at `now` MUST NOT re-trigger burst auto-restriction!
    let ten_mins_ago = (Utc::now() - Duration::minutes(10))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for i in 1..=5 {
        let ch = if i <= 3 { CH_GENERAL } else { CH_OTHER };
        let fid = warnings::add_channel_warning(
            &pool,
            guild_id,
            ch,
            member_burst,
            &format!("Burst round 1 #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE warnings SET created_at = $1 WHERE id = $2")
            .bind(&ten_mins_ago)
            .bind(fid)
            .execute(&pool)
            .await
            .unwrap();
    }
    let burst_res = db_flag_abuse::create_restriction(
        &pool,
        &NewFlagRestriction {
            guild_id,
            user_id: member_burst,
            source: SOURCE_AUTO_BURST,
            moderator_id: 0,
            reason: "Burst restriction round 1",
            trigger_summary: Some("5 flags in 30m"),
            case_id: None,
            duration_hours: 1,
        },
    )
    .await
    .unwrap();
    // Simulate exact same-second created_at as the burst flags and an expired/served restriction.
    let expired_at = (Utc::now() - Duration::minutes(2))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query(
        "UPDATE safety_flag_restrictions SET created_at = $1, expires_at = $2 WHERE id = $3",
    )
    .bind(&ten_mins_ago)
    .bind(&expired_at)
    .bind(burst_res.id)
    .execute(&pool)
    .await
    .unwrap();

    let new_flag_id = warnings::add_channel_warning(
        &pool,
        guild_id,
        CH_GENERAL,
        member_burst,
        "Single flag after burst restriction expired",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    on_channel_flag_persisted(
        &handle.http,
        &handle.cache,
        &state,
        GuildId::new(guild_id),
        GenericChannelId::new(CH_GENERAL),
        member_burst,
        FlagType::Yellow,
        Some(new_flag_id),
        false,
    )
    .await;

    assert!(
        db_flag_abuse::get_active_restriction(&pool, guild_id, member_burst)
            .await
            .unwrap()
            .is_none(),
        "1 new flag after a served burst restriction must NOT re-trigger burst auto-restriction"
    );

    // Ensure false-alarm events table wasn't polluted for backlog user.
    let (fa_events, _) =
        db_flag_abuse::list_abuse_events(&pool, guild_id, Some(EVENT_MEMBER_FALSE_ALARM), 50, 0)
            .await
            .unwrap();
    assert!(
        fa_events
            .iter()
            .all(|e| e.user_id != Some(member_backlog as i64)),
        "backlog user must have zero false-alarm abuse events"
    );
}

// ── [MOD-05 / CHAOS-10] Crisis Cap Exemption, Cross-Channel Cooldown & Lock ─

#[tokio::test]
async fn mod05_crisis_cap_cross_channel_cooldown_concurrent_lock_and_restricted_red() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_561_000_000_000_000_001;
    let state = build_state(pool.clone(), guild_id);
    let user_cd: u64 = 1_561_000_000_000_200_001;
    let user_cap: u64 = 1_561_000_000_000_200_002;
    let user_race: u64 = 1_561_000_000_000_200_003;
    let user_restricted: u64 = 1_561_000_000_000_200_004;

    // 1. Cross-channel `/yellow -> /red` cooldown bypass is BLOCKED; same-channel ALLOWED.
    let t0 = Instant::now();
    let claim =
        claim_member_flag_cooldown(&state, guild_id, user_cd, CH_GENERAL, FlagType::Yellow, t0)
            .expect("initial yellow in CH_GENERAL succeeds");

    // Cross-channel `/red` in CH_OTHER 5s later MUST hit the 120s user cooldown!
    let cross_peek = peek_member_flag_cooldown(
        &state,
        guild_id,
        user_cd,
        CH_OTHER,
        FlagType::Red,
        t0 + StdDuration::from_secs(5),
    );
    assert!(
        matches!(cross_peek, Err(CooldownBlock::UserCooldown(_))),
        "cross-channel /yellow -> /red must be blocked by user cooldown, got {cross_peek:?}"
    );
    let cross_claim = claim_member_flag_cooldown(
        &state,
        guild_id,
        user_cd,
        CH_OTHER,
        FlagType::Red,
        t0 + StdDuration::from_secs(5),
    );
    assert!(matches!(cross_claim, Err(CooldownBlock::UserCooldown(_))));

    // Same-channel `/red` in CH_GENERAL 5s later MUST bypass cooldown!
    assert!(
        peek_member_flag_cooldown(
            &state,
            guild_id,
            user_cd,
            CH_GENERAL,
            FlagType::Red,
            t0 + StdDuration::from_secs(5),
        )
        .is_ok()
    );
    let esc_claim = claim_member_flag_cooldown(
        &state,
        guild_id,
        user_cd,
        CH_GENERAL,
        FlagType::Red,
        t0 + StdDuration::from_secs(5),
    )
    .expect("same-channel /yellow -> /red escalation must bypass user & channel cooldowns");
    esc_claim.rollback(&state);
    claim.rollback(&state);

    // Pure helper direct verification
    assert!(
        check_user_flag_cooldown_window(
            Some((t0, FlagType::Yellow, Some(CH_GENERAL))),
            FlagType::Red,
            CH_OTHER,
            bot_flag::MEMBER_FLAG_USER_COOLDOWN,
            t0 + StdDuration::from_secs(10),
        )
        .is_err()
    );
    assert!(
        check_user_flag_cooldown_window(
            Some((t0, FlagType::Yellow, Some(CH_GENERAL))),
            FlagType::Red,
            CH_GENERAL,
            bot_flag::MEMBER_FLAG_USER_COOLDOWN,
            t0 + StdDuration::from_secs(10),
        )
        .is_ok()
    );

    // 2. Daily flag cap: 5-minute same-channel `Yellow -> Red` crisis escalation exemption.
    let mut cfg_input = SafetyFlagSettingsInput {
        daily_flag_cap: 2,
        velocity_escalation_enabled: true,
        velocity_window_minutes: 10,
        velocity_threshold: 3,
        velocity_distinct_reporters_min: 2,
        velocity_cooldown_minutes: 15,
        repeat_pattern_enabled: true,
        burst_window_minutes: 30,
        burst_threshold: 3,
        cross_channel_window_minutes: 60,
        cross_channel_threshold: 3,
        false_alarm_window_days: 14,
        false_alarm_threshold: 3,
        pattern_alert_cooldown_minutes: 60,
        auto_restrict_enabled: true,
        auto_restrict_false_alarm_threshold: 5,
        auto_restrict_burst_threshold: 5,
        auto_restrict_duration_hours: 24,
        default_manual_restriction_hours: 24,
        dm_on_restriction_change: true,
    };
    db_flag_abuse::upsert_settings(&pool, guild_id, &cfg_input)
        .await
        .unwrap();

    // User reaches daily cap (2/2): yellow in CH_GENERAL (6m ago) + yellow in CH_OTHER (now).
    let old_yellow = warnings::add_channel_warning(
        &pool,
        guild_id,
        CH_GENERAL,
        user_cap,
        "Older yellow",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    let six_mins_ago = (Utc::now() - Duration::minutes(6))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE warnings SET created_at = $1 WHERE id = $2")
        .bind(&six_mins_ago)
        .bind(old_yellow)
        .execute(&pool)
        .await
        .unwrap();

    warnings::add_channel_warning(
        &pool,
        guild_id,
        CH_OTHER,
        user_cap,
        "Active yellow at cap",
        FlagType::Yellow,
    )
    .await
    .unwrap();

    // Another `/yellow` at cap is blocked.
    assert!(
        check_member_daily_cap(&state, guild_id, user_cap, CH_OTHER, FlagType::Yellow)
            .await
            .is_err()
    );
    // `/red` in an unrelated channel (CH_EXEMPT) is blocked.
    assert!(
        check_member_daily_cap(&state, guild_id, user_cap, CH_EXEMPT, FlagType::Red)
            .await
            .is_err()
    );
    // `/red` in CH_GENERAL (>5m since yellow) is blocked.
    assert!(
        check_member_daily_cap(&state, guild_id, user_cap, CH_GENERAL, FlagType::Red)
            .await
            .is_err()
    );
    // `/red` in CH_OTHER (within 5m of same-channel `/yellow`) IS EXEMPTED!
    assert!(
        check_member_daily_cap(&state, guild_id, user_cap, CH_OTHER, FlagType::Red)
            .await
            .is_ok(),
        "same-channel Yellow -> Red within 5 minutes must bypass daily_flag_cap"
    );
    // Once that crisis `/red` persists, a SECOND `/red` in CH_OTHER must NOT keep bypassing the cap.
    warnings::add_channel_warning(
        &pool,
        guild_id,
        CH_OTHER,
        user_cap,
        "Crisis escalation red",
        FlagType::Red,
    )
    .await
    .unwrap();
    assert!(
        check_member_daily_cap(&state, guild_id, user_cap, CH_OTHER, FlagType::Red)
            .await
            .is_err(),
        "repeat /red after already escalating must not bypass daily_flag_cap again"
    );

    // 3. Concurrent cap-check + DB insert serialization (CHAOS-10):
    //    daily_flag_cap = 1, 2 concurrent tasks racing `/yellow` (CH_GENERAL) & `/red` (CH_OTHER).
    cfg_input.daily_flag_cap = 1;
    db_flag_abuse::upsert_settings(&pool, guild_id, &cfg_input)
        .await
        .unwrap();

    let submit_one = |ch: u64, ft: FlagType| {
        let st = state.clone();
        async move {
            match acquire_member_flag_submission(&st, guild_id, user_race, ch, ft, Instant::now())
                .await
            {
                MemberFlagPrecheck::Allowed {
                    claim: _c,
                    _submission_guard,
                } => {
                    // Simulate Discord REST RTT before DB insert while holding the submission lock.
                    tokio::time::sleep(StdDuration::from_millis(50)).await;
                    warnings::add_channel_warning(&st.pool, guild_id, ch, user_race, "race", ft)
                        .await
                        .unwrap();
                    true
                }
                _ => false,
            }
        }
    };

    let (r1, r2) = tokio::join!(
        submit_one(CH_GENERAL, FlagType::Yellow),
        submit_one(CH_OTHER, FlagType::Red),
    );
    assert_eq!(
        usize::from(r1) + usize::from(r2),
        1,
        "exactly one concurrent flag submission may pass daily_flag_cap=1"
    );
    let persisted_count = warnings::count_user_channel_flags_since(
        &pool,
        guild_id,
        user_race,
        Utc::now() - Duration::hours(24),
    )
    .await
    .unwrap();
    assert_eq!(persisted_count, 1);

    // 4. Restricted member `/red` attempt: rate-limited staff log + conditional `/ask-a-mod open`.
    db_flag_abuse::create_restriction(
        &pool,
        &NewFlagRestriction {
            guild_id,
            user_id: user_restricted,
            source: SOURCE_MANUAL,
            moderator_id: MOD_UID,
            reason: "Testing restricted red visibility",
            trigger_summary: None,
            case_id: None,
            duration_hours: 12,
        },
    )
    .await
    .unwrap();

    // Ask a Mod without a configured host channel MUST NOT suggest `/ask-a-mod open`.
    let msg_unconfigured = check_active_restriction_for_member(&state, guild_id, user_restricted)
        .await
        .expect_err("restricted user must be blocked");
    assert!(
        !msg_unconfigured.contains("/ask-a-mod open"),
        "must not suggest /ask-a-mod open when host channel is unconfigured: {msg_unconfigured}"
    );
    assert!(msg_unconfigured.contains("message a moderator directly"));

    // Enable AND configure Ask a Mod host channel -> includes `/ask-a-mod open`.
    ask_mod_settings::upsert_settings(
        &pool,
        guild_id,
        &AskModSettingsUpdate {
            enabled: true,
            parent_channel_id: Some(CH_GENERAL),
            staff_alert_channel_id: None,
            ping_role_ids: vec![],
            max_open_per_user: 2,
            cooldown_minutes: 5,
            auto_archive_minutes: 4320,
            welcome_message: None,
            dm_on_close: true,
        },
    )
    .await
    .unwrap();
    let msg_enabled = check_active_restriction_for_member(&state, guild_id, user_restricted)
        .await
        .expect_err("restricted user must be blocked");
    assert!(msg_enabled.contains("/ask-a-mod open"));

    // Disable Ask a Mod for the guild -> MUST NOT suggest `/ask-a-mod open`.
    ask_mod_settings::upsert_settings(
        &pool,
        guild_id,
        &AskModSettingsUpdate {
            enabled: false,
            parent_channel_id: None,
            staff_alert_channel_id: None,
            ping_role_ids: vec![],
            max_open_per_user: 2,
            cooldown_minutes: 5,
            auto_archive_minutes: 4320,
            welcome_message: None,
            dm_on_close: true,
        },
    )
    .await
    .unwrap();

    let msg_disabled = check_active_restriction_for_member(&state, guild_id, user_restricted)
        .await
        .expect_err("restricted user must still be blocked when ask_mod disabled");
    assert!(
        !msg_disabled.contains("/ask-a-mod open"),
        "must not suggest /ask-a-mod open when Ask a Mod is disabled: {msg_disabled}"
    );
    assert!(msg_disabled.contains("message a moderator directly"));

    // Rate-limited `restricted_red_attempt` logging for staff visibility.
    let now_r = Instant::now();
    assert!(
        record_restricted_red_attempt(&state, guild_id, user_restricted, CH_GENERAL, now_r).await,
        "first restricted /red attempt must be logged"
    );
    assert!(
        !record_restricted_red_attempt(
            &state,
            guild_id,
            user_restricted,
            CH_GENERAL,
            now_r + StdDuration::from_secs(10),
        )
        .await,
        "repeat restricted /red attempt within cooldown must be rate-limited"
    );
    let (logs, _) = db::moderation::list_actions_filtered(
        &pool,
        guild_id,
        &ModerationLogFilter {
            action: Some("restricted_red_attempt"),
            target_user_id: Some(user_restricted),
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].severity_weight, 0);
    assert_eq!(logs[0].channel_id, Some(CH_GENERAL as i64));

    // After cooldown elapses, a subsequent attempt logs a second visibility entry.
    assert!(
        record_restricted_red_attempt(
            &state,
            guild_id,
            user_restricted,
            CH_GENERAL,
            now_r + RESTRICTED_RED_ATTEMPT_COOLDOWN + StdDuration::from_secs(1),
        )
        .await
    );
    bot_flag::cleanup_guild_state(guild_id);
    bot_flag_abuse::cleanup_guild_state(guild_id);
}

// ── [MOD-06] Async Velocity Escalation Does Not Block 3s Interaction Reply ──

#[tokio::test]
async fn mod06_dedup_velocity_escalation_runs_asynchronously_without_blocking() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_562_000_000_000_000_001;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), ROLE_MOD.to_string());
    env.insert("MOD_LOG_CHANNEL_ID".into(), CH_MOD_LOG.to_string());
    env.insert("FLAG_ALERT_CHANNEL_ID".into(), CH_FLAG_ALERTS.to_string());
    env.insert(
        "FLAG_NOTIFY_USER_IDS".into(),
        format!("{ADMIN_UID},{MOD_UID}"),
    );
    env.insert(
        "SESSION_SECRET".into(),
        "wave-b-mod06-session-secret-0123456789abcdef0123456789".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let rep1: u64 = 1_562_000_000_000_300_001;
    let rep2: u64 = 1_562_000_000_000_300_002;
    let rep3: u64 = 1_562_000_000_000_300_003;

    // Simulate slow 250ms DM fan-out on the mock Discord API.
    let (handle, rec, _guard) = attach_mock_discord(&state, guild_id, &[], false, 250).await;

    // Seed 2 persisted yellows in CH_GENERAL; rep3's dedup-blocked yellow tips threshold = 3.
    warnings::add_channel_warning(&pool, guild_id, CH_GENERAL, rep1, "y1", FlagType::Yellow)
        .await
        .unwrap();
    warnings::add_channel_warning(&pool, guild_id, CH_GENERAL, rep2, "y2", FlagType::Yellow)
        .await
        .unwrap();

    // Spawning `on_dedup_blocked_yellow_attempt` returns immediately (<50ms), while the
    // background task completes the slow DM fan-out and persists `channel_velocity_escalation`.
    let start = Instant::now();
    let http = handle.http.clone();
    let cache = handle.cache.clone();
    let st = state.clone();
    let bg_task = tokio::spawn(async move {
        on_dedup_blocked_yellow_attempt(
            &http,
            &cache,
            &st,
            GuildId::new(guild_id),
            GenericChannelId::new(CH_GENERAL),
            rep3,
        )
        .await;
    });
    assert!(
        start.elapsed() < StdDuration::from_millis(50),
        "spawning velocity escalation must return well under Discord's 3s interaction deadline"
    );

    bg_task.await.unwrap();
    assert!(
        rec.dm_calls.load(Ordering::SeqCst) >= 2,
        "background velocity escalation must still deliver staff DM fan-out"
    );
    let (events, _) =
        db_flag_abuse::list_abuse_events(&pool, guild_id, Some(EVENT_CHANNEL_VELOCITY), 10, 0)
            .await
            .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].user_id, None,
        "velocity escalation stays anonymous"
    );
}

// ── [MOD-08] Composite Message Surfaces, Token-Glue & Unicode Evasions ──────

#[tokio::test]
async fn mod08_automod_composite_surfaces_token_glue_and_unicode_folding() {
    let guild_id: u64 = 1_563_000_000_000_000_001;
    let author_id: u64 = 1_563_000_000_000_400_001;

    // 1. Token-glue punctuation boundaries vs Scunthorpe protection.
    let kw_rule = sample_rule("keyword", "scam, hell, cunt, giveaway", json!({}));
    for evasive in [
        "hi,s.c.a.m",
        "free/s-c-a-m",
        "check\\s.c.a.m",
        "ok;s.c.a.m",
        "deal:s.c.a.m",
        "a|s.c.a.m",
        "(s.c.a.m)",
        "[s.c.a.m]",
        "\"s.c.a.m\"",
        "hi,s,c,a,m",
    ] {
        let ctx = MessageEvalContext {
            raw_content: evasive,
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 0,
        };
        assert_eq!(
            evaluate_rules(std::slice::from_ref(&kw_rule), &ctx).1.len(),
            1,
            "missed token-glue evasion {evasive:?}"
        );
    }

    for benign in [
        "Welcome to Scunthorpe!",
        "hello everyone",
        "nice seashell",
        "this camera works great",
        "this,camera/test",
        "h.e.l.l.o there",
        "classic,asset",
    ] {
        let ctx = MessageEvalContext {
            raw_content: benign,
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 0,
        };
        assert!(
            evaluate_rules(std::slice::from_ref(&kw_rule), &ctx)
                .1
                .is_empty(),
            "false positive on benign text {benign:?}"
        );
    }

    // 2. Unicode confusables: circled, squared/negative-squared, regional indicator, homoglyphs,
    //    and non-ASCII Unicode `.to_lowercase()` case folding.
    for unicode_evasion in [
        "ⓢⓒⓐⓜ",     // circled lowercase
        "ⓈⒸⒶⓂ",     // circled uppercase
        "🅂🄲🄰🄼",     // squared
        "🆂🅲🅰🅼",     // negative squared
        "🇸🇨🇦🇲",     // regional indicator emoji letters
        "ɡiveaway", // U+0261 script g
        "heӏӏ",     // U+04CF Cyrillic palochka
    ] {
        let ctx = MessageEvalContext {
            raw_content: unicode_evasion,
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 0,
        };
        assert_eq!(
            evaluate_rules(std::slice::from_ref(&kw_rule), &ctx).1.len(),
            1,
            "missed Unicode evasion {unicode_evasion:?} (norm={:?})",
            normalize_content(unicode_evasion)
        );
    }

    // Non-ASCII Unicode `.to_lowercase()` (Cyrillic & Greek uppercase outside ASCII map).
    let unicode_rule = sample_rule("keyword", "жук, δωσε", json!({}));
    for non_ascii in ["ЖУК", "ΔΩΣΕ", "ж.у.к"] {
        let ctx = MessageEvalContext {
            raw_content: non_ascii,
            mention_count: 0,
            channel_id: None,
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &|_| 0,
        };
        assert_eq!(
            evaluate_rules(std::slice::from_ref(&unicode_rule), &ctx)
                .1
                .len(),
            1,
            "missed non-ASCII case-folded keyword {non_ascii:?}"
        );
    }

    // 3. Composite message surfaces: Forwarded messages (`message_snapshots`), Polls (`poll`),
    //    and Attachments (`filename`, `title`, `description`/alt-text), all with EMPTY `msg.content`!
    let link_rule = sample_rule(
        "link_filter",
        "evil.example",
        json!({ "mode": "blocklist" }),
    );
    let rules = vec![kw_rule, link_rule];

    // 3a. Forwarded message with link in snapshot content & banned word in snapshot attachment alt-text.
    let forwarded_msg = make_discord_message(
        guild_id,
        CH_GENERAL,
        1001,
        author_id,
        "",
        json!({
            "message_snapshots": [{
                "message": {
                    "content": "Claim now at https://evil.example/drop",
                    "timestamp": "2026-12-07T11:55:00Z",
                    "mentions": [],
                    "mention_roles": [],
                    "attachments": [{
                        "id": "9001",
                        "filename": "promo.png",
                        "description": "hidden s.c.a.m alt text",
                        "size": 128,
                        "url": "https://cdn.discordapp.com/attachments/1/2/promo.png",
                        "proxy_url": "https://media.discordapp.net/attachments/1/2/promo.png"
                    }],
                    "embeds": [],
                    "type": 0
                }
            }]
        }),
    );
    let fwd_text = build_automod_inspection_content(&forwarded_msg);
    assert!(fwd_text.contains("https://evil.example/drop"));
    assert!(fwd_text.contains("hidden s.c.a.m alt text"));
    let fwd_ctx = MessageEvalContext {
        raw_content: &fwd_text,
        mention_count: 0,
        channel_id: Some(CH_GENERAL),
        parent_channel_id: None,
        category_id: None,
        role_ids: &[],
        spam_window_counts: &|_| 0,
    };
    assert_eq!(
        evaluate_rules(&rules, &fwd_ctx).1.len(),
        2,
        "forwarded message must hit both keyword (attachment alt-text) and link_filter rules"
    );

    // 3b. Discord Poll with empty `msg.content` and banned keyword in answer label.
    let poll_msg = make_discord_message(
        guild_id,
        CH_GENERAL,
        1002,
        author_id,
        "",
        json!({
            "poll": {
                "question": { "text": "Which prize do you want?" },
                "answers": [
                    { "answer_id": 1, "poll_media": { "text": "Normal option" } },
                    { "answer_id": 2, "poll_media": { "text": "Click https://evil.example/poll" } }
                ],
                "allow_multiselect": false,
                "layout_type": 1
            }
        }),
    );
    let poll_text = build_automod_inspection_content(&poll_msg);
    let poll_ctx = MessageEvalContext {
        raw_content: &poll_text,
        mention_count: 0,
        channel_id: Some(CH_GENERAL),
        parent_channel_id: None,
        category_id: None,
        role_ids: &[],
        spam_window_counts: &|_| 0,
    };
    assert_eq!(
        evaluate_rules(&rules, &poll_ctx).1.len(),
        1,
        "poll answer link must be caught by automod"
    );

    // 3c. Attachment filename + alt-text description with empty `msg.content`.
    let att_msg = make_discord_message(
        guild_id,
        CH_GENERAL,
        1003,
        author_id,
        "",
        json!({
            "attachments": [{
                "id": "9002",
                "filename": "scam_bundle.png",
                "description": "Free giveaway inside",
                "size": 256,
                "url": "https://cdn.discordapp.com/attachments/1/2/scam_bundle.png",
                "proxy_url": "https://media.discordapp.net/attachments/1/2/scam_bundle.png"
            }]
        }),
    );
    let att_text = build_automod_inspection_content(&att_msg);
    let att_ctx = MessageEvalContext {
        raw_content: &att_text,
        mention_count: 0,
        channel_id: Some(CH_GENERAL),
        parent_channel_id: None,
        category_id: None,
        role_ids: &[],
        spam_window_counts: &|_| 0,
    };
    assert_eq!(
        evaluate_rules(&rules, &att_ctx).1.len(),
        1,
        "attachment filename/description must be caught by automod"
    );
}

// ── [MOD-09] `spam_rate` Off-by-One, Exempt Bleed & Concurrent Enforce Races ─

#[tokio::test]
async fn mod09_spam_rate_threshold_exempt_bleed_and_concurrent_enforce_races() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_564_000_000_000_000_001;
    let state = build_state(pool.clone(), guild_id);
    let user_exempt: u64 = 1_564_000_000_000_500_001;
    let user_burst: u64 = 1_564_000_000_000_500_002;
    let user_kick_race: u64 = 1_564_000_000_000_500_003;

    // 1. Pure threshold off-by-one check (`count > max_messages`, NOT `>=`).
    let spam_rule = sample_rule(
        "spam_rate",
        "",
        json!({ "max_messages": 3, "window_seconds": 10 }),
    );
    for count in [1usize, 2, 3] {
        let counter = |_w: u64| count;
        let ctx = MessageEvalContext {
            raw_content: "hello",
            mention_count: 0,
            channel_id: Some(CH_GENERAL),
            parent_channel_id: None,
            category_id: None,
            role_ids: &[],
            spam_window_counts: &counter,
        };
        assert!(
            evaluate_rules(std::slice::from_ref(&spam_rule), &ctx)
                .1
                .is_empty(),
            "count={count} must NOT trigger spam_rate with max_messages=3"
        );
    }
    let counter_4 = |_w: u64| 4usize;
    let hit_ctx = MessageEvalContext {
        raw_content: "hello",
        mention_count: 0,
        channel_id: Some(CH_GENERAL),
        parent_channel_id: None,
        category_id: None,
        role_ids: &[],
        spam_window_counts: &counter_4,
    };
    assert_eq!(
        evaluate_rules(std::slice::from_ref(&spam_rule), &hit_ctx)
            .1
            .len(),
        1,
        "count=4 (> max_messages=3) MUST trigger spam_rate"
    );

    // Verify `should_record_spam_sample` skips exempt channel, exempt category, and exempt role.
    let mut exempt_spam_rule = spam_rule.clone();
    exempt_spam_rule.exempt_channel_ids =
        json!([CH_EXEMPT.to_string(), CAT_EXEMPT.to_string()]).to_string();
    exempt_spam_rule.exempt_role_ids = json!([ROLE_EXEMPT.to_string()]).to_string();
    assert!(!should_record_spam_sample(
        std::slice::from_ref(&exempt_spam_rule),
        false,
        Some(CH_EXEMPT),
        None,
        None,
        &[ROLE_MEMBER],
    ));
    assert!(!should_record_spam_sample(
        std::slice::from_ref(&exempt_spam_rule),
        false,
        Some(CH_IN_EXEMPT_CAT),
        None,
        Some(CAT_EXEMPT),
        &[ROLE_MEMBER],
    ));
    assert!(!should_record_spam_sample(
        std::slice::from_ref(&exempt_spam_rule),
        false,
        Some(CH_GENERAL),
        None,
        None,
        &[ROLE_EXEMPT],
    ));
    assert!(should_record_spam_sample(
        std::slice::from_ref(&exempt_spam_rule),
        false,
        Some(CH_GENERAL),
        None,
        None,
        &[ROLE_MEMBER],
    ));

    // 2. End-to-end exempt-channel bleed + concurrent spam_rate burst + concurrent enforce/kick 404 race!
    let (handle, rec, _guard) = attach_mock_discord(
        &state,
        guild_id,
        &[
            (user_exempt, "exempt_chatter", &[ROLE_MEMBER]),
            (user_burst, "burst_spammer", &[ROLE_MEMBER]),
            (user_kick_race, "scam_racer", &[ROLE_MEMBER]),
        ],
        true, // Mock Discord returns 404 Unknown Member on any 2nd kick!
        0,
    )
    .await;

    db_automod::create_rule(
        &pool,
        guild_id,
        ADMIN_UID,
        &AutomodRuleInput {
            name: "Anti-Spam Burst".to_string(),
            rule_type: "spam_rate".to_string(),
            pattern: String::new(),
            config_json: json!({ "max_messages": 3, "window_seconds": 30 }),
            tier: "enforce".to_string(),
            action: "warn".to_string(),
            action_duration_minutes: None,
            track: "conduct".to_string(),
            exempt_channel_ids: vec![CH_EXEMPT.to_string(), CAT_EXEMPT.to_string()],
            exempt_role_ids: vec![ROLE_EXEMPT.to_string()],
            enabled: true,
        },
    )
    .await
    .unwrap();

    db_automod::create_rule(
        &pool,
        guild_id,
        ADMIN_UID,
        &AutomodRuleInput {
            name: "Instant Kick Scam".to_string(),
            rule_type: "keyword".to_string(),
            pattern: "instantscamtoken".to_string(),
            config_json: json!({}),
            tier: "enforce".to_string(),
            action: "kick".to_string(),
            action_duration_minutes: None,
            track: "content".to_string(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();
    invalidate_automod_rules_cache(guild_id);

    // 2a. Exempt-channel bleed: 5 rapid messages in CH_EXEMPT + 5 in CH_IN_EXEMPT_CAT,
    //     then 1 normal message in CH_GENERAL -> ZERO enforcement!
    for i in 0..5u64 {
        let m1 = make_discord_message(
            guild_id,
            CH_EXEMPT,
            2000 + i,
            user_exempt,
            "bot cmd",
            json!({}),
        );
        assert!(
            !evaluate_and_enforce_message_with_handles(
                &handle.http,
                &handle.cache,
                &m1,
                &state,
                false
            )
            .await
        );
        let m2 = make_discord_message(
            guild_id,
            CH_IN_EXEMPT_CAT,
            2100 + i,
            user_exempt,
            "cat cmd",
            json!({}),
        );
        assert!(
            !evaluate_and_enforce_message_with_handles(
                &handle.http,
                &handle.cache,
                &m2,
                &state,
                false
            )
            .await
        );
    }
    assert!(
        state
            .automod_spam_windows
            .get(&(guild_id, user_exempt))
            .is_none(),
        "exempt channels must never push timestamps into automod_spam_windows"
    );
    let normal_msg = make_discord_message(
        guild_id,
        CH_GENERAL,
        2200,
        user_exempt,
        "hi general!",
        json!({}),
    );
    assert!(
        !evaluate_and_enforce_message_with_handles(
            &handle.http,
            &handle.cache,
            &normal_msg,
            &state,
            false
        )
        .await,
        "1st message in non-exempt channel after exempt channel chatter must NOT trigger spam_rate"
    );

    // 2b. Concurrent spam_rate burst: 3 allowed messages, then 4 concurrent burst messages (#4..#7).
    for i in 0..3u64 {
        let m = make_discord_message(guild_id, CH_GENERAL, 3000 + i, user_burst, "msg", json!({}));
        assert!(
            !evaluate_and_enforce_message_with_handles(
                &handle.http,
                &handle.cache,
                &m,
                &state,
                false
            )
            .await,
            "messages 1..=3 must not trigger max_messages=3"
        );
    }
    let burst_futs: Vec<_> =
        (0..4u64)
            .map(|i| {
                let http = handle.http.clone();
                let cache = handle.cache.clone();
                let st = state.clone();
                let m = make_discord_message(
                    guild_id,
                    CH_GENERAL,
                    3100 + i,
                    user_burst,
                    "burst!",
                    json!({}),
                );
                async move {
                    evaluate_and_enforce_message_with_handles(&http, &cache, &m, &st, false).await
                }
            })
            .collect();
    let burst_results = futures_util::future::join_all(burst_futs).await;
    assert!(burst_results.into_iter().any(|r| r));

    let (burst_cases, _) = db::moderation::list_actions_filtered(
        &pool,
        guild_id,
        &ModerationLogFilter {
            target_user_id: Some(user_burst),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        burst_cases.len(),
        1,
        "concurrent spam_rate burst must record exactly 1 moderation case, got {}",
        burst_cases.len()
    );
    assert!(
        state
            .automod_spam_windows
            .get(&(guild_id, user_burst))
            .is_none(),
        "spam_rate window must be cleared immediately on trigger"
    );

    // 2c. Concurrent `enforce`/`kick` race: 3 simultaneous scam messages MUST execute ONLY 1 kick
    //     call, delete all 3 messages, record ONLY 1 `kick` case, and emit ZERO 404 panic cards!
    let prev_deletes = rec.deleted_messages.load(Ordering::SeqCst);
    let kick_futs: Vec<_> =
        (0..3u64)
            .map(|i| {
                let http = handle.http.clone();
                let cache = handle.cache.clone();
                let st = state.clone();
                let m = make_discord_message(
                    guild_id,
                    CH_GENERAL,
                    4000 + i,
                    user_kick_race,
                    "instantscamtoken",
                    json!({}),
                );
                async move {
                    evaluate_and_enforce_message_with_handles(&http, &cache, &m, &st, false).await
                }
            })
            .collect();
    let kick_results = futures_util::future::join_all(kick_futs).await;
    assert!(kick_results.into_iter().all(|r| r));

    assert_eq!(
        rec.kick_calls.load(Ordering::SeqCst),
        1,
        "per-user enforce lock + removal dedup must issue exactly 1 Discord kick API call"
    );
    assert_eq!(
        rec.deleted_messages.load(Ordering::SeqCst) - prev_deletes,
        3,
        "all 3 concurrent scam messages must still be deleted"
    );
    let (kick_cases, _) = db::moderation::list_actions_filtered(
        &pool,
        guild_id,
        &ModerationLogFilter {
            target_user_id: Some(user_kick_race),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        kick_cases.len(),
        1,
        "concurrent kick burst must produce exactly 1 case (no bogus warn_yellow fallback)"
    );
    assert_eq!(kick_cases[0].action, "kick");

    let posted = rec.posted_messages.lock().unwrap();
    assert!(
        !posted
            .iter()
            .any(|(_, body)| body.contains("Discord kick API failed AFTER pre-removal DM")),
        "must never post a false 404 pre-removal DM panic card on concurrent burst"
    );

    bot_automod::cleanup_guild_state(guild_id);
}

// ── [PERF-04] Bounded 30s Automod Rule Cache & Write Invalidation ───────────

#[tokio::test]
async fn perf04_automod_rule_cache_hits_and_invalidates_on_all_api_mutations() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_565_000_000_000_000_001;
    let state = build_state(pool.clone(), guild_id);
    let app = build_router(state.clone());

    let admin_cookie =
        create_signed_session_cookie(&state, "sess-cache-admin", ADMIN_UID, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-cache-mod", MOD_UID, false, true, false).await;

    invalidate_automod_rules_cache(guild_id);

    // 1. Create rule via API -> invalidates cache -> first read populates cache.
    let (st_create, created) = send_json(
        &app,
        Method::POST,
        "/api/automod/rules",
        &admin_cookie,
        Some(json!({
            "name": "Cache Rule 1",
            "rule_type": "keyword",
            "pattern": "alpha_token",
            "tier": "shadow",
            "action": "warn"
        })),
    )
    .await;
    assert_eq!(st_create, StatusCode::CREATED, "{created}");
    let rule_id = created["id"].as_i64().unwrap();

    let first_fetch = get_cached_enabled_rules(&state, guild_id).await.unwrap();
    assert_eq!(first_fetch.len(), 1);
    assert_eq!(first_fetch[0].pattern, "alpha_token");

    // Mutate pattern directly in SQL (bypassing API): cache MUST return stale cached snapshot
    // within the 30s TTL, proving hot-path reads are actually served from RAM.
    sqlx::query("UPDATE automod_rules SET pattern = 'out_of_band_sql_edit' WHERE id = $1")
        .bind(rule_id)
        .execute(&pool)
        .await
        .unwrap();
    let cached_hit = get_cached_enabled_rules(&state, guild_id).await.unwrap();
    assert_eq!(
        cached_hit[0].pattern, "alpha_token",
        "within 30s TTL, get_cached_enabled_rules must serve from cache without re-querying DB"
    );

    // 2. PUT update via API -> MUST invalidate cache immediately!
    let (st_upd, updated) = send_json(
        &app,
        Method::PUT,
        &format!("/api/automod/rules/{rule_id}"),
        &admin_cookie,
        Some(json!({
            "name": "Cache Rule 1",
            "rule_type": "keyword",
            "pattern": "beta_token",
            "tier": "shadow",
            "action": "warn",
            "enabled": true
        })),
    )
    .await;
    assert_eq!(st_upd, StatusCode::OK, "{updated}");
    let after_update = get_cached_enabled_rules(&state, guild_id).await.unwrap();
    assert_eq!(after_update[0].pattern, "beta_token");

    // 3. POST promote via API -> MUST invalidate cache immediately!
    let (st_prom, promoted) = send_json(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st_prom, StatusCode::OK, "{promoted}");
    let after_promote = get_cached_enabled_rules(&state, guild_id).await.unwrap();
    assert_eq!(after_promote[0].tier, "soft");

    // 4. Proposal create + Admin approve via API -> MUST invalidate cache immediately!
    let (st_prop, prop) = send_json(
        &app,
        Method::POST,
        "/api/automod/proposals",
        &mod_cookie,
        Some(json!({
            "proposal_kind": "create_rule",
            "proposed_tier": "soft",
            "rationale": "Block gamma_token spam waves",
            "rule_payload": {
                "name": "Proposed Cache Rule",
                "rule_type": "keyword",
                "pattern": "gamma_token",
                "tier": "soft",
                "action": "warn",
                "enabled": true
            }
        })),
    )
    .await;
    assert_eq!(st_prop, StatusCode::CREATED, "{prop}");
    let proposal_id = prop["id"].as_i64().unwrap();

    // Warm cache before approval (still 1 rule).
    assert_eq!(
        get_cached_enabled_rules(&state, guild_id)
            .await
            .unwrap()
            .len(),
        1
    );

    let (st_app, approved) = send_json(
        &app,
        Method::POST,
        &format!("/api/automod/proposals/{proposal_id}/approve"),
        &admin_cookie,
        Some(json!({ "review_note": "Looks good" })),
    )
    .await;
    assert_eq!(st_app, StatusCode::OK, "{approved}");
    let after_approve = get_cached_enabled_rules(&state, guild_id).await.unwrap();
    assert_eq!(
        after_approve.len(),
        2,
        "approving a create_rule proposal must invalidate the automod rule cache immediately"
    );

    // 5. DELETE rule via API -> MUST invalidate cache immediately!
    let (st_del, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/automod/rules/{rule_id}"),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st_del, StatusCode::NO_CONTENT);
    let after_delete = get_cached_enabled_rules(&state, guild_id).await.unwrap();
    assert_eq!(
        after_delete.len(),
        1,
        "deleting a rule must invalidate the automod rule cache immediately"
    );
    assert!(after_delete.iter().all(|r| r.id != rule_id));

    bot_automod::cleanup_guild_state(guild_id);
}
