mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use poise::serenity_prelude as serenity;
use serde_json::Value;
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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_session_cookie, test_pool};
use wlm_discord_bot::api;
use wlm_discord_bot::api::routes::compute_role_channel_access;
use wlm_discord_bot::bot::qa::workers::run_qa_xp_sweep;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::qa::{self, QaSettingsUpdate};
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_ID: u64 = 1_382_491_029_384_756_800;
const FOREIGN_ROLE_ID: u64 = 1_999_888_777_666_555_444;
const BOT_UID: u64 = 1_400_000_000_000_000_001;
const BOT_OWNER_UID: u64 = 1_400_000_000_000_000_002;
const GUILD_OWNER_UID: u64 = 1_400_000_000_000_000_003;
const LIVE_ADMIN_UID: u64 = 1_400_000_000_000_000_004;
const MANAGE_GUILD_ONLY_UID: u64 = 1_400_000_000_000_000_005;
const SCOPED_ADMIN_UID: u64 = 1_400_000_000_000_000_006;
const SENIOR_MOD_UID: u64 = 1_400_000_000_000_000_007;
const JUNIOR_MOD_UID: u64 = 1_400_000_000_000_000_008;
const REGULAR_MEMBER_UID: u64 = 1_400_000_000_000_000_009;
const UNCACHED_MEMBER_UID: u64 = 1_400_000_000_000_000_010;
const EXTRA_MEMBER_UID: u64 = 1_400_000_000_000_000_011;

const ROLE_BOT_TOP: u64 = 1_500_000_000_000_000_050;
const ROLE_ADMIN: u64 = 1_500_000_000_000_000_040;
const ROLE_HIGH_TARGET: u64 = 1_500_000_000_000_000_035;
const ROLE_SCOPED_ADMIN: u64 = 1_500_000_000_000_000_030;
const ROLE_MANAGE_GUILD_ONLY: u64 = 1_500_000_000_000_000_028;
const ROLE_SENIOR_MOD: u64 = 1_500_000_000_000_000_025;
const ROLE_JUNIOR_MOD: u64 = 1_500_000_000_000_000_020;
const ROLE_LOW_COSMETIC: u64 = 1_500_000_000_000_000_010;
const ROLE_MANAGED: u64 = 1_500_000_000_000_000_011;
const ROLE_DANGEROUS_MOD: u64 = 1_500_000_000_000_000_012;
const ROLE_DANGEROUS_MENTION: u64 = 1_500_000_000_000_000_013;
const ROLE_SUPPORTER: u64 = 1_500_000_000_000_000_014;
const ROLE_SPLATTED: u64 = 1_500_000_000_000_000_015;
const ROLE_MEMBER: u64 = 1_500_000_000_000_000_005;

const CH_PUBLIC: u64 = 1_600_000_000_000_000_001;
const CH_PRIVATE: u64 = 1_600_000_000_000_000_002;

/// Local loopback proxy that immediately rejects every outbound Discord HTTP call with 502 while
/// counting how many calls were attempted (guaranteeing zero real network access and exact hit counts).
async fn spawn_counting_http_proxy() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                )
                .await;
            let _ = sock.shutdown().await;
        }
    });
    (format!("http://{addr}"), hits)
}

fn make_role(id: u64, name: &str, position: i16, permissions: Permissions, managed: bool) -> Role {
    let mut role = Role::default();
    role.id = RoleId::new(id);
    role.guild_id = GuildId::new(GUILD_ID);
    role.name = name.parse().unwrap();
    role.position = position;
    role.permissions = permissions;
    let mut val = serde_json::to_value(&role).unwrap();
    val["managed"] = serde_json::json!(managed);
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
    member.roles = serde_json::from_value(serde_json::json!(role_ids)).unwrap();
    member
}

fn make_channel(id: u64, name: &str, overwrites: Vec<PermissionOverwrite>) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(id);
    ch.base.guild_id = GuildId::new(GUILD_ID);
    ch.base.kind = ChannelType::Text;
    ch.base.name = name.parse().unwrap();
    ch.permission_overwrites =
        serde_json::from_value(serde_json::to_value(overwrites).unwrap()).unwrap();
    ch
}

async fn attach_mock_discord_handle(state: &AppState) -> Arc<AtomicUsize> {
    let (proxy_url, hits) = spawn_counting_http_proxy().await;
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

    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(serde_json::json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-test-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    let mut guild = Guild::default();
    guild.id = GuildId::new(GUILD_ID);
    guild.name = "Wave2 Security Test Guild".parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);

    let roles = [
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
            "Starlight",
            3,
            Permissions::empty(),
            false,
        ),
        make_role(ROLE_MANAGED, "Booster", 4, Permissions::empty(), true),
        make_role(
            ROLE_DANGEROUS_MOD,
            "DangerMod",
            5,
            Permissions::MANAGE_ROLES,
            false,
        ),
        make_role(
            ROLE_DANGEROUS_MENTION,
            "Announcer",
            6,
            Permissions::MENTION_EVERYONE,
            false,
        ),
        make_role(ROLE_SUPPORTER, "Supporter", 7, Permissions::empty(), false),
        make_role(ROLE_SPLATTED, "Splatted", 8, Permissions::empty(), false),
        make_role(
            ROLE_JUNIOR_MOD,
            "Junior Mod",
            10,
            Permissions::MODERATE_MEMBERS,
            false,
        ),
        make_role(
            ROLE_SENIOR_MOD,
            "Senior Mod",
            15,
            Permissions::MODERATE_MEMBERS,
            false,
        ),
        make_role(
            ROLE_MANAGE_GUILD_ONLY,
            "Config Manager",
            18,
            Permissions::MANAGE_GUILD,
            false,
        ),
        make_role(
            ROLE_SCOPED_ADMIN,
            "Scoped Admin",
            20,
            Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES | Permissions::SEND_MESSAGES,
            false,
        ),
        make_role(ROLE_HIGH_TARGET, "Council", 25, Permissions::empty(), false),
        make_role(
            ROLE_ADMIN,
            "Server Admin",
            30,
            Permissions::ADMINISTRATOR,
            false,
        ),
        make_role(
            ROLE_BOT_TOP,
            "WLM Bot",
            50,
            Permissions::ADMINISTRATOR,
            false,
        ),
    ];
    for r in roles {
        guild.roles.insert(r);
    }

    let members = [
        make_member(BOT_UID, "wlm-test-bot", &[ROLE_BOT_TOP]),
        make_member(GUILD_OWNER_UID, "guild-owner", &[]),
        make_member(BOT_OWNER_UID, "bot-owner", &[]),
        make_member(LIVE_ADMIN_UID, "live-admin", &[ROLE_ADMIN]),
        make_member(
            MANAGE_GUILD_ONLY_UID,
            "manage-guild-only",
            &[ROLE_MANAGE_GUILD_ONLY],
        ),
        make_member(SCOPED_ADMIN_UID, "scoped-admin", &[ROLE_SCOPED_ADMIN]),
        make_member(SENIOR_MOD_UID, "senior-mod", &[ROLE_SENIOR_MOD]),
        make_member(JUNIOR_MOD_UID, "junior-mod", &[ROLE_JUNIOR_MOD]),
        make_member(REGULAR_MEMBER_UID, "regular-member", &[ROLE_MEMBER]),
        make_member(EXTRA_MEMBER_UID, "extra-member", &[ROLE_MEMBER]),
    ];
    for m in members {
        guild.members.insert(m);
    }

    let public_ch = make_channel(CH_PUBLIC, "general", vec![]);
    let private_ch = make_channel(
        CH_PRIVATE,
        "secret-council",
        vec![PermissionOverwrite {
            allow: Permissions::empty(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(RoleId::new(GUILD_ID)),
        }],
    );
    let channels_vec = vec![public_ch, private_ch];

    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(&channels_vec).unwrap();
    guild_val["guild_scheduled_events"] = serde_json::json!([]);
    let _verified: Guild = serde_json::from_value(guild_val.clone())
        .expect("mock Guild JSON must deserialize cleanly");
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    assert!(
        cache.guild(GuildId::new(GUILD_ID)).is_some(),
        "mock guild must populate serenity cache"
    );

    state
        .mark_bot_ready(
            "wlm-test-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;
    hits
}

fn build_state(pool: sqlx::PgPool, with_bot_token: bool, local_bypass: bool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave2-security-test-secret-with-more-than-32-characters-abcdef".into(),
    );
    env.insert(
        "FLAG_MODERATOR_ROLE_IDS".into(),
        format!("{ROLE_JUNIOR_MOD},{ROLE_SENIOR_MOD}"),
    );
    env.insert("APPROVAL_MEMBER_ROLE_ID".into(), ROLE_MEMBER.to_string());
    env.insert("SUPPORTER_ROLE_ID".into(), ROLE_SUPPORTER.to_string());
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
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn send_req(
    app: &axum::Router,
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
async fn private_note_metadata_only_and_redaction_across_dossier_modlogs_case_detail_and_offline_fail_closed()
 {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false);
    let router = api::build_router(state.clone());

    let admin_cookie =
        create_signed_session_cookie(&state, "w2-note-admin", LIVE_ADMIN_UID, true, true, true)
            .await;
    let junior_cookie =
        create_signed_session_cookie(&state, "w2-note-jmod", JUNIOR_MOD_UID, false, true, false)
            .await;

    // 1. Adding & deleting a staff note via API writes metadata ONLY to moderation_logs (never raw body).
    let secret_body = "ULTRA_CONFIDENTIAL_STAFF_NOTE_987654";
    let (st, created_note) = send_req(
        &router,
        Method::POST,
        &format!("/api/members/{REGULAR_MEMBER_UID}/notes"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "content": secret_body })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created_note}");
    let note_id = created_note["id"].as_i64().unwrap();

    let (st, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/members/{REGULAR_MEMBER_UID}/notes/{note_id}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (raw_logs, _) = db::moderation::list_actions_filtered(
        &pool,
        GUILD_ID,
        &db::moderation::ModerationLogFilter {
            target_user_id: Some(REGULAR_MEMBER_UID),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(raw_logs.len(), 2);
    for row in &raw_logs {
        assert!(
            !row.reason.contains(secret_body),
            "moderation_logs must never store raw note body: {}",
            row.reason
        );
    }
    assert!(
        raw_logs
            .iter()
            .any(|r| r.action == "note" && r.reason == format!("Staff note #{note_id} added"))
    );
    assert!(raw_logs.iter().any(
        |r| r.action == "note_deleted" && r.reason == format!("Staff note #{note_id} deleted")
    ));

    // 2. Seed legacy raw note logs + real notes on REGULAR_MEMBER_UID, JUNIOR_MOD_UID, SENIOR_MOD_UID, UNCACHED_MEMBER_UID.
    let legacy_secret_regular = "LEGACY_RAW_NOTE_FOR_REGULAR_MEMBER";
    let legacy_secret_self = "LEGACY_HR_NOTE_ABOUT_JUNIOR_MOD";
    let legacy_secret_senior = "LEGACY_SENSITIVE_NOTE_ABOUT_SENIOR_MOD";

    db::notes::add_note(
        &pool,
        GUILD_ID,
        REGULAR_MEMBER_UID,
        LIVE_ADMIN_UID,
        "Admin",
        "Private note on regular member",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_ID,
        SENIOR_MOD_UID,
        LIVE_ADMIN_UID,
        "Admin",
        "Private note on senior mod",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_ID,
        UNCACHED_MEMBER_UID,
        LIVE_ADMIN_UID,
        "Admin",
        "Private note on uncached member",
    )
    .await
    .unwrap();

    let regular_case_id = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "note",
        Some(REGULAR_MEMBER_UID),
        None,
        LIVE_ADMIN_UID,
        legacy_secret_regular,
    )
    .await
    .unwrap();
    let self_case_id = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "note_deleted",
        Some(JUNIOR_MOD_UID),
        None,
        LIVE_ADMIN_UID,
        legacy_secret_self,
    )
    .await
    .unwrap();
    let senior_case_id = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "note",
        Some(SENIOR_MOD_UID),
        None,
        LIVE_ADMIN_UID,
        legacy_secret_senior,
    )
    .await
    .unwrap();
    db::moderation_cases::add_case_comment(
        &pool,
        GUILD_ID,
        self_case_id,
        LIVE_ADMIN_UID,
        "Follow-up private HR comment",
    )
    .await
    .unwrap();

    // 3. Bot is OFFLINE (DISCORD_BOT_TOKEN set, handle == None): non-admin mod FAILS CLOSED across
    //    dossier, moderation logs (including ?q= search oracle), and case detail!
    let (st, dos_offline) = send_req(
        &router,
        Method::GET,
        &format!("/api/members/{REGULAR_MEMBER_UID}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        dos_offline["notes"].as_array().unwrap().is_empty(),
        "offline non-admin mod must fail closed and hide dossier notes"
    );
    assert!(
        !dos_offline.to_string().contains(legacy_secret_regular),
        "offline non-admin mod dossier recent_mod_logs must redact note reasons"
    );

    let (st, logs_offline) = send_req(
        &router,
        Method::GET,
        "/api/moderation/logs",
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let logs_offline_str = logs_offline.to_string();
    assert!(!logs_offline_str.contains(legacy_secret_regular));
    assert!(!logs_offline_str.contains(legacy_secret_self));
    assert!(!logs_offline_str.contains(legacy_secret_senior));

    // Search oracle check: ?q=LEGACY_HR_NOTE must return 0 matches for junior mod.
    let (st, oracle_resp) = send_req(
        &router,
        Method::GET,
        "/api/moderation/logs?q=LEGACY_HR_NOTE",
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(oracle_resp["logs"].as_array().unwrap().len(), 0);
    assert_eq!(oracle_resp["total_count"], 0);

    // Case detail redacts reason & hides comments for unauthorized non-admin mod.
    let (st, case_self_offline) = send_req(
        &router,
        Method::GET,
        &format!("/api/moderation/cases/{self_case_id}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!case_self_offline.to_string().contains(legacy_secret_self));
    assert!(case_self_offline["comments"].as_array().unwrap().is_empty());

    let (st, case_reg_offline) = send_req(
        &router,
        Method::GET,
        &format!("/api/moderation/cases/{regular_case_id}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!case_reg_offline.to_string().contains(legacy_secret_regular));

    // Admin STILL sees everything even while bot is offline.
    let (st, admin_dos) = send_req(
        &router,
        Method::GET,
        &format!("/api/members/{REGULAR_MEMBER_UID}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(admin_dos["notes"].as_array().unwrap().len(), 1);
    assert!(admin_dos.to_string().contains(legacy_secret_regular));

    let (st, admin_case) = send_req(
        &router,
        Method::GET,
        &format!("/api/moderation/cases/{self_case_id}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(admin_case.to_string().contains(legacy_secret_self));
    assert_eq!(admin_case["comments"].as_array().unwrap().len(), 1);

    // 4. Attach live Discord cache: junior mod can view lower-ranked REGULAR_MEMBER_UID,
    //    but STILL fails closed for higher-ranked SENIOR_MOD_UID, self, and UNCACHED_MEMBER_UID.
    let _hits = attach_mock_discord_handle(&state).await;

    let (st, dos_reg_live) = send_req(
        &router,
        Method::GET,
        &format!("/api/members/{REGULAR_MEMBER_UID}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dos_reg_live["notes"].as_array().unwrap().len(), 1);
    assert!(dos_reg_live.to_string().contains(legacy_secret_regular));

    let (st, dos_senior_live) = send_req(
        &router,
        Method::GET,
        &format!("/api/members/{SENIOR_MOD_UID}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(dos_senior_live["notes"].as_array().unwrap().is_empty());
    assert!(!dos_senior_live.to_string().contains(legacy_secret_senior));

    let (st, dos_uncached_live) = send_req(
        &router,
        Method::GET,
        &format!("/api/members/{UNCACHED_MEMBER_UID}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        dos_uncached_live["notes"].as_array().unwrap().is_empty(),
        "uncached target must fail closed for non-admin mod"
    );

    let (st, case_senior_live) = send_req(
        &router,
        Method::GET,
        &format!("/api/moderation/cases/{senior_case_id}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!case_senior_live.to_string().contains(legacy_secret_senior));
}

#[tokio::test]
async fn moderation_case_void_and_appeal_fail_closed_offline_and_on_higher_or_uncached_issuing_mod()
{
    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false);
    let router = api::build_router(state.clone());

    let bot_owner_cookie =
        create_signed_session_cookie(&state, "w2-case-bowner", BOT_OWNER_UID, true, true, true)
            .await;
    let guild_owner_cookie =
        create_signed_session_cookie(&state, "w2-case-gowner", GUILD_OWNER_UID, true, true, true)
            .await;
    let admin_cookie =
        create_signed_session_cookie(&state, "w2-case-admin", LIVE_ADMIN_UID, true, true, true)
            .await;
    let junior_cookie =
        create_signed_session_cookie(&state, "w2-case-jmod", JUNIOR_MOD_UID, false, true, false)
            .await;

    let senior_case = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "warn_yellow",
        Some(REGULAR_MEMBER_UID),
        None,
        SENIOR_MOD_UID,
        "Warning issued by senior mod",
    )
    .await
    .unwrap();
    let owner_case = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "warn_yellow",
        Some(REGULAR_MEMBER_UID),
        None,
        GUILD_OWNER_UID,
        "Warning issued by guild owner",
    )
    .await
    .unwrap();
    let uncached_mod_case = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "warn_yellow",
        None,
        None,
        UNCACHED_MEMBER_UID,
        "Warning issued by uncached mod",
    )
    .await
    .unwrap();
    let owner_no_target_case = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "warn_yellow",
        None,
        None,
        GUILD_OWNER_UID,
        "Guild owner case without target",
    )
    .await
    .unwrap();
    let bot_owner_void_case = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "warn_yellow",
        Some(REGULAR_MEMBER_UID),
        None,
        SENIOR_MOD_UID,
        "Case voidable by bot owner offline",
    )
    .await
    .unwrap();

    // 1. Offline (DISCORD_BOT_TOKEN set, handle == None): BOTH non-owner Admin AND Moderator fail closed with 503.
    let (st_adm_off, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/moderation/cases/{owner_case}/void"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "reason": "Offline override attempt", "reverse": false })),
    )
    .await;
    assert_eq!(st_adm_off, StatusCode::SERVICE_UNAVAILABLE);

    let (st_mod_off, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/moderation/cases/{senior_case}/void"),
        Some(&junior_cookie),
        Some(serde_json::json!({ "reason": "Offline mod override attempt", "reverse": false })),
    )
    .await;
    assert_eq!(st_mod_off, StatusCode::SERVICE_UNAVAILABLE);

    // Bot Owner IS allowed offline when reverse == false.
    let (st_owner_off, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/moderation/cases/{bot_owner_void_case}/void"),
        Some(&bot_owner_cookie),
        Some(serde_json::json!({ "reason": "Bot owner offline review", "reverse": false })),
    )
    .await;
    assert_eq!(st_owner_off, StatusCode::OK);

    // 2. Online with populated guild cache: uncached issuing mod fails closed (503 on REST error) for non-owners!
    let _hits = attach_mock_discord_handle(&state).await;

    let (st_uncached_adm, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/moderation/cases/{uncached_mod_case}/void"),
        Some(&admin_cookie),
        Some(
            serde_json::json!({ "reason": "Non-owner overriding uncached mod", "reverse": false }),
        ),
    )
    .await;
    assert!(
        matches!(
            st_uncached_adm,
            StatusCode::FORBIDDEN | StatusCode::SERVICE_UNAVAILABLE
        ),
        "non-owner override of uncached issuing mod must fail closed, got {st_uncached_adm}"
    );

    // Non-owner Admin overriding Guild Owner's case online -> 403 FORBIDDEN!
    let (st_adm_owner, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/moderation/cases/{owner_no_target_case}/void"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "reason": "Non-owner overriding guild owner", "reverse": false })),
    )
    .await;
    assert_eq!(st_adm_owner, StatusCode::FORBIDDEN);

    // Guild owner can still override a case when issuing mod is uncached (checked via cache owner_id).
    let (st_gowner, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/moderation/cases/{uncached_mod_case}/void"),
        Some(&guild_owner_cookie),
        Some(serde_json::json!({ "reason": "Guild owner override", "reverse": false })),
    )
    .await;
    assert_eq!(st_gowner, StatusCode::OK);

    // Junior mod overriding higher-ranked senior mod's case (no target so no REST fetch needed) -> 403 FORBIDDEN!
    let no_target_senior_case = db::moderation::record_action(
        &pool,
        GUILD_ID,
        "warn_yellow",
        None,
        None,
        SENIOR_MOD_UID,
        "Senior mod case",
    )
    .await
    .unwrap();
    let (st_jmod_senior, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/moderation/cases/{no_target_senior_case}/void"),
        Some(&junior_cookie),
        Some(serde_json::json!({ "reason": "Junior override", "reverse": false })),
    )
    .await;
    assert_eq!(st_jmod_senior, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn channel_overwrite_rbac_blocks_confused_deputy_and_inherits_everyone_admin() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false);
    let hits = attach_mock_discord_handle(&state).await;
    let router = api::build_router(state.clone());

    let mg_only_cookie = create_signed_session_cookie(
        &state,
        "w2-ow-mgonly",
        MANAGE_GUILD_ONLY_UID,
        true,
        true,
        true,
    )
    .await;
    let scoped_cookie =
        create_signed_session_cookie(&state, "w2-ow-scoped", SCOPED_ADMIN_UID, true, true, true)
            .await;
    let live_admin_cookie =
        create_signed_session_cookie(&state, "w2-ow-admin", LIVE_ADMIN_UID, true, true, true).await;

    let send_bits = Permissions::SEND_MESSAGES.bits().to_string();
    let webhook_bits = Permissions::MANAGE_WEBHOOKS.bits().to_string();

    // 1. MANAGE_GUILD-only admin (no MANAGE_ROLES in channel) -> 403 FORBIDDEN, 0 Discord HTTP calls.
    let (st, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        Some(&mg_only_cookie),
        Some(serde_json::json!({ "allow": send_bits, "deny": "0" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 2. Scoped admin missing VIEW_CHANNEL in private channel -> 403 FORBIDDEN, 0 Discord HTTP calls.
    let (st, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PRIVATE}/overwrites/{ROLE_LOW_COSMETIC}"),
        Some(&scoped_cookie),
        Some(serde_json::json!({ "allow": send_bits, "deny": "0" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 3. Scoped admin targeting equal or higher role -> 403 FORBIDDEN on BOTH PUT and DELETE.
    for target_role in [ROLE_SCOPED_ADMIN, ROLE_HIGH_TARGET] {
        let (st_put, _) = send_req(
            &router,
            Method::PUT,
            &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{target_role}"),
            Some(&scoped_cookie),
            Some(serde_json::json!({ "allow": send_bits, "deny": "0" })),
        )
        .await;
        assert_eq!(st_put, StatusCode::FORBIDDEN);

        let (st_del, _) = send_req(
            &router,
            Method::DELETE,
            &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{target_role}"),
            Some(&scoped_cookie),
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::FORBIDDEN);
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 4. Scoped admin granting MANAGE_WEBHOOKS (permission bit they don't hold) -> 403 FORBIDDEN.
    let (st, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        Some(&scoped_cookie),
        Some(serde_json::json!({ "allow": webhook_bits, "deny": "0" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 5. Scoped admin granting SEND_MESSAGES (held!) on lower role in viewable channel passes RBAC
    //    and attempts the Discord HTTP call (our counting proxy replies 502 -> BAD_GATEWAY).
    let (st, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PUBLIC}/overwrites/{ROLE_LOW_COSMETIC}"),
        Some(&scoped_cookie),
        Some(serde_json::json!({ "allow": send_bits, "deny": "0" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert!(hits.load(Ordering::SeqCst) >= 1);

    // 6. Live Discord ADMINISTRATOR passes RBAC even on private channel & high role.
    let before = hits.load(Ordering::SeqCst);
    let (st, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PRIVATE}/overwrites/{ROLE_HIGH_TARGET}"),
        Some(&live_admin_cookie),
        Some(serde_json::json!({ "allow": webhook_bits, "deny": "0" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert!(hits.load(Ordering::SeqCst) > before);

    // 7. Local unauthenticated bypass (`session_id.is_none()`) still passes actor RBAC cleanly.
    let local_state = build_state(pool.clone(), true, true);
    let local_hits = attach_mock_discord_handle(&local_state).await;
    let local_router = api::build_router(local_state);
    let (st, _) = send_req(
        &local_router,
        Method::PUT,
        &format!("/api/roles/channels/{CH_PRIVATE}/overwrites/{ROLE_HIGH_TARGET}"),
        None,
        Some(serde_json::json!({ "allow": webhook_bits, "deny": "0" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert!(local_hits.load(Ordering::SeqCst) >= 1);

    // 8. compute_role_channel_access honors @everyone ADMINISTRATOR inheritance.
    let cell = compute_role_channel_access(
        false,
        Permissions::empty(),
        Permissions::ADMINISTRATOR,
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        None,
        false,
    );
    assert_eq!(cell.level, "admin");
    assert!(cell.can_view && cell.can_send && cell.can_manage);
}

#[tokio::test]
async fn offline_everyone_and_foreign_guild_role_injection_rejected_across_settings_endpoints() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false);
    let router = api::build_router(state.clone());

    let admin_cookie = create_signed_session_cookie(
        &state,
        "w2-role-inj-admin",
        LIVE_ADMIN_UID,
        true,
        true,
        true,
    )
    .await;

    let everyone = GUILD_ID.to_string();
    let foreign = FOREIGN_ROLE_ID.to_string();

    // 1. Offline @everyone rejection (400 BAD_REQUEST) across PUT /api/config role fields.
    for body in [
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "approval_unapproved_role_id": everyone
        }),
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "approval_member_role_id": everyone
        }),
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "welcome_wagon_role_id": everyone
        }),
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "welcome_new_in_town_role_id": everyone
        }),
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "flag_moderator_role_ids": [everyone]
        }),
    ] {
        let (st, resp) = send_req(
            &router,
            Method::PUT,
            "/api/config",
            Some(&admin_cookie),
            Some(body),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for @everyone: {resp}"
        );
    }

    // 2. Offline @everyone rejection across Q&A, Ask-a-Mod, and XP settings/multipliers.
    let (st_qa_ev, _) = send_req(
        &router,
        Method::PUT,
        "/api/qa/settings",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "enabled": true,
            "mod_alert_channel_id": null,
            "helper_channel_id": null,
            "helper_role_id": everyone,
            "escalation_enabled": true,
            "xp_awards_enabled": false,
            "xp_accepted_answer": 25,
            "xp_highly_voted_question": 10,
            "xp_highly_voted_answer": 15,
            "highly_voted_question_threshold": 5,
            "highly_voted_answer_threshold": 3,
            "questions_per_day": 5,
            "answers_per_day": 20
        })),
    )
    .await;
    assert_eq!(st_qa_ev, StatusCode::BAD_REQUEST);

    let (st_ask_ev, _) = send_req(
        &router,
        Method::PUT,
        "/api/ask-mod/settings",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "enabled": true,
            "parent_channel_id": null,
            "staff_alert_channel_id": null,
            "ping_role_ids": [everyone],
            "max_open_per_user": 3,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "dm_on_close": true
        })),
    )
    .await;
    assert_eq!(st_ask_ev, StatusCode::BAD_REQUEST);

    let (st_xp_ev, _) = send_req(
        &router,
        Method::PUT,
        "/api/xp/settings",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "message_xp_enabled": true,
            "message_xp_min": 10,
            "message_xp_max": 30,
            "message_cooldown_seconds": 45,
            "message_min_length": 3,
            "message_daily_cap": 1000,
            "voice_xp_enabled": false,
            "voice_xp_per_interval": 15,
            "voice_interval_minutes": 5,
            "voice_daily_cap": 600,
            "voice_min_channel_members": 2,
            "reaction_xp_enabled": false,
            "reaction_xp_min": 2,
            "reaction_xp_max": 6,
            "reaction_cooldown_seconds": 30,
            "reaction_daily_cap": 200,
            "admin_daily_award_cap": 500,
            "excluded_role_ids": [everyone]
        })),
    )
    .await;
    assert_eq!(st_xp_ev, StatusCode::BAD_REQUEST);

    let (st_mult_ev, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/xp/multipliers/{GUILD_ID}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "multiplier": 1.5 })),
    )
    .await;
    assert_eq!(st_mult_ev, StatusCode::BAD_REQUEST);

    // 3. Offline modification of role IDs fails closed with 503 SERVICE_UNAVAILABLE while non-role
    //    updates and clearing to null still succeed (200 OK).
    let (st_cfg_503, _) = send_req(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "welcome_graduation_threshold": 50,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "welcome_wagon_role_id": foreign
        })),
    )
    .await;
    assert_eq!(st_cfg_503, StatusCode::SERVICE_UNAVAILABLE);

    let (st_cfg_ok, _) = send_req(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "welcome_graduation_threshold": 52,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "welcome_wagon_role_id": null
        })),
    )
    .await;
    assert_eq!(st_cfg_ok, StatusCode::OK);

    let (st_qa_503, _) = send_req(
        &router,
        Method::PUT,
        "/api/qa/settings",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "enabled": true,
            "mod_alert_channel_id": null,
            "helper_channel_id": null,
            "helper_role_id": foreign,
            "escalation_enabled": true,
            "xp_awards_enabled": false,
            "xp_accepted_answer": 25,
            "xp_highly_voted_question": 10,
            "xp_highly_voted_answer": 15,
            "highly_voted_question_threshold": 5,
            "highly_voted_answer_threshold": 3,
            "questions_per_day": 5,
            "answers_per_day": 20
        })),
    )
    .await;
    assert_eq!(st_qa_503, StatusCode::SERVICE_UNAVAILABLE);

    let (st_ask_503, _) = send_req(
        &router,
        Method::PUT,
        "/api/ask-mod/settings",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "enabled": true,
            "parent_channel_id": null,
            "staff_alert_channel_id": null,
            "ping_role_ids": [foreign],
            "max_open_per_user": 3,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "dm_on_close": true
        })),
    )
    .await;
    assert_eq!(st_ask_503, StatusCode::SERVICE_UNAVAILABLE);

    let (st_mult_503, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/xp/multipliers/{FOREIGN_ROLE_ID}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "multiplier": 1.5 })),
    )
    .await;
    assert_eq!(st_mult_503, StatusCode::SERVICE_UNAVAILABLE);

    // 4. When bot is connected with live guild cache, foreign-guild role IDs return 400 BAD_REQUEST
    //    while valid in-guild role IDs succeed (200 OK).
    let _hits = attach_mock_discord_handle(&state).await;

    let (st_foreign_cfg, _) = send_req(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "welcome_graduation_threshold": 52,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "welcome_wagon_role_id": foreign
        })),
    )
    .await;
    assert_eq!(st_foreign_cfg, StatusCode::BAD_REQUEST);

    let (st_foreign_mult, _) = send_req(
        &router,
        Method::PUT,
        &format!("/api/xp/multipliers/{FOREIGN_ROLE_ID}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "multiplier": 1.5 })),
    )
    .await;
    assert_eq!(st_foreign_mult, StatusCode::BAD_REQUEST);

    let (st_valid_cfg, _) = send_req(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "welcome_graduation_threshold": 52,
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "welcome_wagon_role_id": ROLE_LOW_COSMETIC.to_string()
        })),
    )
    .await;
    assert_eq!(st_valid_cfg, StatusCode::OK);
}

#[tokio::test]
async fn qa_category_description_clears_to_null_and_preserves_when_omitted() {
    let pool = test_pool().await;
    let state = build_state(pool, false, false);
    let router = api::build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "w2-qa-desc-admin", LIVE_ADMIN_UID, true, true, true)
            .await;

    let (st, created) = send_req(
        &router,
        Method::POST,
        "/api/qa/categories",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "name": "Pronoun Help",
            "description": "Ask respectful questions about pronouns"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    let cat_id = created["id"].as_i64().unwrap();
    assert_eq!(
        created["description"],
        "Ask respectful questions about pronouns"
    );

    // Omitting `description` preserves the existing value.
    let (st, kept) = send_req(
        &router,
        Method::PUT,
        &format!("/api/qa/categories/{cat_id}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "display_order": 3 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{kept}");
    assert_eq!(
        kept["description"],
        "Ask respectful questions about pronouns"
    );

    // Passing `"description": null` explicitly clears it to NULL.
    let (st, cleared) = send_req(
        &router,
        Method::PUT,
        &format!("/api/qa/categories/{cat_id}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "description": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cleared}");
    assert!(
        cleared["description"].is_null(),
        "explicit description: null must clear description, got {cleared}"
    );
}

#[tokio::test]
async fn xp_level_rewards_reject_dangerous_reserved_and_managed_roles_at_grant_time() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false);
    // Persist Splatted role in guild settings so gcfg.tomato_splatted_role_id == Some(ROLE_SPLATTED).
    db::settings::set_tomato_splatted_role_id(&pool, GUILD_ID, Some(ROLE_SPLATTED), false)
        .await
        .unwrap();
    state.invalidate_guild_config(GUILD_ID);

    let hits = attach_mock_discord_handle(&state).await;

    // Enable Q&A XP awards (max valid accepted-answer XP is 1000). Four accepted answers grant
    // 4000 XP, pushing REGULAR_MEMBER_UID across Levels 2..=9 (cumulative_xp_for_level(9) == 3620).
    qa::upsert_settings(
        &pool,
        GUILD_ID,
        &QaSettingsUpdate {
            enabled: true,
            public_web_enabled: true,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: false,
            forum_auto_archive_on_close: false,
            escalation_enabled: false,
            xp_awards_enabled: true,
            xp_accepted_answer: 1000,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 3,
            questions_per_day: 20,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();

    let cat = qa::create_category(&pool, GUILD_ID, "General", None, 0, None, LIVE_ADMIN_UID)
        .await
        .unwrap();

    // Seed unsafe rewards across levels 2..=9:
    // @everyone, managed, ADMINISTRATOR, MANAGE_ROLES, MENTION_EVERYONE, system mod role, Supporter, Splatted.
    let unsafe_roles = [
        (2, GUILD_ID),
        (3, ROLE_MANAGED),
        (4, ROLE_ADMIN),
        (5, ROLE_DANGEROUS_MOD),
        (6, ROLE_DANGEROUS_MENTION),
        (7, ROLE_JUNIOR_MOD),
        (8, ROLE_SUPPORTER),
        (9, ROLE_SPLATTED),
    ];
    for &(lvl, rid) in &unsafe_roles {
        db::levels::upsert_level_role_reward(&pool, GUILD_ID, lvl, rid, 0)
            .await
            .unwrap();
    }

    for i in 0..4 {
        let q = qa::ask_question(
            &pool,
            GUILD_ID,
            EXTRA_MEMBER_UID,
            cat.id,
            &format!("How do I start part {i}?"),
            "Checking level reward safety enforcement on XP level-up.",
            &[],
            false,
        )
        .await
        .unwrap();
        qa::moderate_question(&pool, GUILD_ID, q.id, SENIOR_MOD_UID, "approved", None)
            .await
            .unwrap();
        let a = qa::submit_answer(
            &pool,
            GUILD_ID,
            q.id,
            REGULAR_MEMBER_UID,
            "Welcome! Here is a helpful getting-started answer.",
            false,
        )
        .await
        .unwrap();
        qa::moderate_answer(&pool, GUILD_ID, a.id, SENIOR_MOD_UID, "approved", None)
            .await
            .unwrap();
        qa::accept_answer(&pool, GUILD_ID, q.id, a.id, EXTRA_MEMBER_UID)
            .await
            .unwrap();
    }

    let awarded = run_qa_xp_sweep(&state).await;
    assert_eq!(awarded, 4);
    let profile = db::levels::get_user(&pool, REGULAR_MEMBER_UID, GUILD_ID)
        .await
        .unwrap()
        .unwrap();
    assert!(
        profile.level >= 9,
        "member must have crossed all unsafe levels 2..=9, got level {}",
        profile.level
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "grant_level_rewards_with_handles MUST NOT call Discord add_member_role for any unsafe/reserved role!"
    );

    // Now configure a SAFE cosmetic role at Level 2 and level up EXTRA_MEMBER_UID -> MUST attempt Discord HTTP grant!
    db::levels::upsert_level_role_reward(&pool, GUILD_ID, 2, ROLE_LOW_COSMETIC, 0)
        .await
        .unwrap();
    let q2 = qa::ask_question(
        &pool,
        GUILD_ID,
        REGULAR_MEMBER_UID,
        cat.id,
        "Second question for safe role reward?",
        "Verifying a safe cosmetic reward role still triggers Discord role assignment.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q2.id, SENIOR_MOD_UID, "approved", None)
        .await
        .unwrap();
    let a2 = qa::submit_answer(
        &pool,
        GUILD_ID,
        q2.id,
        EXTRA_MEMBER_UID,
        "Safe cosmetic rewards should still be granted cleanly.",
        false,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, a2.id, SENIOR_MOD_UID, "approved", None)
        .await
        .unwrap();
    qa::accept_answer(&pool, GUILD_ID, q2.id, a2.id, REGULAR_MEMBER_UID)
        .await
        .unwrap();

    let awarded2 = run_qa_xp_sweep(&state).await;
    assert_eq!(awarded2, 1);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "safe cosmetic level reward role must trigger exactly one Discord role-grant HTTP attempt"
    );
}
