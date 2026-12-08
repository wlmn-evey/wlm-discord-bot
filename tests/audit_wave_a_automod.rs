mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use poise::serenity_prelude as serenity;
use serde_json::Value;
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_session_cookie, test_pool};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_A: u64 = 1_450_000_000_000_000_001;
const GUILD_B: u64 = 1_450_000_000_000_000_002;

const BOT_UID: u64 = 1_451_000_000_000_000_001;
const BOT_OWNER_UID: u64 = 1_451_000_000_000_000_002;
const GUILD_OWNER_UID: u64 = 1_451_000_000_000_000_003;
const FULL_ADMIN_UID: u64 = 1_451_000_000_000_000_004;
const MANAGE_GUILD_ONLY_UID: u64 = 1_451_000_000_000_000_005;
const TIMEOUT_ADMIN_UID: u64 = 1_451_000_000_000_000_006;
const KICK_ADMIN_UID: u64 = 1_451_000_000_000_000_007;
const BAN_ADMIN_UID: u64 = 1_451_000_000_000_000_008;
const MOD_UID: u64 = 1_451_000_000_000_000_009;
const WW_UID: u64 = 1_451_000_000_000_000_010;
const WW_OTHER_UID: u64 = 1_451_000_000_000_000_011;
const GUILD_B_ADMIN_UID: u64 = 1_451_000_000_000_000_012;

const ROLE_BOT: u64 = 1_452_000_000_000_000_050;
const ROLE_FULL_ADMIN: u64 = 1_452_000_000_000_000_040;
const ROLE_MANAGE_GUILD_ONLY: u64 = 1_452_000_000_000_000_030;
const ROLE_TIMEOUT_ADMIN: u64 = 1_452_000_000_000_000_031;
const ROLE_KICK_ADMIN: u64 = 1_452_000_000_000_000_032;
const ROLE_BAN_ADMIN: u64 = 1_452_000_000_000_000_033;
const ROLE_MOD: u64 = 1_452_000_000_000_000_020;
const ROLE_WW: u64 = 1_452_000_000_000_000_010;

async fn spawn_offline_http_proxy() -> (String, Arc<AtomicUsize>) {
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
    member.roles = serde_json::from_value(serde_json::json!(role_ids)).unwrap();
    member
}

async fn attach_mock_discord_handle(state: &AppState) -> Arc<AtomicUsize> {
    let (proxy_url, hits) = spawn_offline_http_proxy().await;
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
        "username": "wlm-automod-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    let mut guild = Guild::default();
    guild.id = GuildId::new(GUILD_A);
    guild.name = "Wave A Automod Guild".parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);

    for r in [
        make_role(GUILD_A, GUILD_A, "@everyone", 0, Permissions::VIEW_CHANNEL),
        make_role(GUILD_A, ROLE_WW, "Welcome Wagon", 5, Permissions::empty()),
        make_role(
            GUILD_A,
            ROLE_MOD,
            "Moderator",
            10,
            Permissions::MODERATE_MEMBERS,
        ),
        make_role(
            GUILD_A,
            ROLE_MANAGE_GUILD_ONLY,
            "Config Admin",
            20,
            Permissions::MANAGE_GUILD,
        ),
        make_role(
            GUILD_A,
            ROLE_TIMEOUT_ADMIN,
            "Timeout Admin",
            21,
            Permissions::MANAGE_GUILD | Permissions::MODERATE_MEMBERS,
        ),
        make_role(
            GUILD_A,
            ROLE_KICK_ADMIN,
            "Kick Admin",
            22,
            Permissions::MANAGE_GUILD | Permissions::KICK_MEMBERS,
        ),
        make_role(
            GUILD_A,
            ROLE_BAN_ADMIN,
            "Ban Admin",
            23,
            Permissions::MANAGE_GUILD | Permissions::BAN_MEMBERS,
        ),
        make_role(
            GUILD_A,
            ROLE_FULL_ADMIN,
            "Full Admin",
            30,
            Permissions::ADMINISTRATOR,
        ),
        make_role(GUILD_A, ROLE_BOT, "WLM Bot", 50, Permissions::ADMINISTRATOR),
    ] {
        guild.roles.insert(r);
    }

    for m in [
        make_member(GUILD_A, BOT_UID, "wlm-automod-bot", &[ROLE_BOT]),
        make_member(GUILD_A, GUILD_OWNER_UID, "guild-owner", &[]),
        make_member(GUILD_A, BOT_OWNER_UID, "bot-owner", &[]),
        make_member(GUILD_A, FULL_ADMIN_UID, "full-admin", &[ROLE_FULL_ADMIN]),
        make_member(
            GUILD_A,
            MANAGE_GUILD_ONLY_UID,
            "manage-guild-only",
            &[ROLE_MANAGE_GUILD_ONLY],
        ),
        make_member(
            GUILD_A,
            TIMEOUT_ADMIN_UID,
            "timeout-admin",
            &[ROLE_TIMEOUT_ADMIN],
        ),
        make_member(GUILD_A, KICK_ADMIN_UID, "kick-admin", &[ROLE_KICK_ADMIN]),
        make_member(GUILD_A, BAN_ADMIN_UID, "ban-admin", &[ROLE_BAN_ADMIN]),
        make_member(GUILD_A, MOD_UID, "moderator", &[ROLE_MOD]),
        make_member(GUILD_A, WW_UID, "welcome-wagon", &[ROLE_WW]),
        make_member(GUILD_A, WW_OTHER_UID, "welcome-wagon-2", &[ROLE_WW]),
    ] {
        guild.members.insert(m);
    }

    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::json!([]);
    guild_val["guild_scheduled_events"] = serde_json::json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    state
        .mark_bot_ready(
            "wlm-automod-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;
    hits
}

async fn test_state() -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_A.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), ROLE_MOD.to_string());
    env.insert("WELCOME_WAGON_ROLE_ID".into(), ROLE_WW.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-a-automod-session-secret-0123456789abcdef0123456789".into(),
    );
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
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
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, parsed)
}

#[tokio::test]
async fn sec_02_manage_guild_only_admin_blocked_on_destructive_enforce_rules() {
    let state = test_state().await;
    attach_mock_discord_handle(&state).await;
    let app = build_router(state.clone());

    let mg_only_cookie = create_signed_session_cookie(
        &state,
        "wa-mg-only",
        MANAGE_GUILD_ONLY_UID,
        true,
        true,
        true,
    )
    .await;
    let timeout_admin_cookie = create_signed_session_cookie(
        &state,
        "wa-timeout-adm",
        TIMEOUT_ADMIN_UID,
        true,
        true,
        true,
    )
    .await;
    let kick_admin_cookie =
        create_signed_session_cookie(&state, "wa-kick-adm", KICK_ADMIN_UID, true, true, true).await;
    let ban_admin_cookie =
        create_signed_session_cookie(&state, "wa-ban-adm", BAN_ADMIN_UID, true, true, true).await;
    let full_admin_cookie =
        create_signed_session_cookie(&state, "wa-full-adm", FULL_ADMIN_UID, true, true, true).await;
    let guild_owner_cookie =
        create_signed_session_cookie(&state, "wa-g-owner", GUILD_OWNER_UID, true, true, true).await;
    let bot_owner_cookie =
        create_signed_session_cookie(&state, "wa-b-owner", BOT_OWNER_UID, true, true, true).await;

    // 1. MANAGE_GUILD-only admin CANNOT create enforce rules with ban, kick, or timeout.
    for action in ["ban", "kick", "timeout"] {
        let (st, body) = send_req(
            &app,
            Method::POST,
            "/api/automod/rules",
            Some(&mg_only_cookie),
            Some(serde_json::json!({
                "name": format!("Blocked {action} rule"),
                "rule_type": "keyword",
                "pattern": "malicious-token",
                "tier": "enforce",
                "action": action,
                "track": "conduct"
            })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "MANAGE_GUILD-only admin must be rejected for enforce/{action}: {body}"
        );
    }

    // 2. MANAGE_GUILD-only admin CAN create soft/ban (soft never executes Discord ban) and enforce/warn.
    let (st_soft_ban, soft_ban) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&mg_only_cookie),
        Some(serde_json::json!({
            "name": "Soft Ban Rule",
            "rule_type": "keyword",
            "pattern": "soft-ban-phrase",
            "tier": "soft",
            "action": "ban",
            "track": "conduct"
        })),
    )
    .await;
    assert_eq!(st_soft_ban, StatusCode::CREATED, "{soft_ban}");
    let soft_ban_id = soft_ban["id"].as_i64().unwrap();

    // Promoting that soft/ban rule to enforce MUST be rejected for MANAGE_GUILD-only admin.
    let (st_prom, prom_body) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{soft_ban_id}/promote"),
        Some(&mg_only_cookie),
        None,
    )
    .await;
    assert_eq!(st_prom, StatusCode::FORBIDDEN, "{prom_body}");

    // MANAGE_GUILD-only admin CAN create enforce/warn, but CANNOT escalate its action to ban via PUT.
    let (st_warn, enforce_warn) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&mg_only_cookie),
        Some(serde_json::json!({
            "name": "Enforce Warn Rule",
            "rule_type": "keyword",
            "pattern": "warn-only-phrase",
            "tier": "enforce",
            "action": "warn",
            "track": "content"
        })),
    )
    .await;
    assert_eq!(st_warn, StatusCode::CREATED, "{enforce_warn}");
    let enforce_warn_id = enforce_warn["id"].as_i64().unwrap();

    let (st_esc, esc_body) = send_req(
        &app,
        Method::PUT,
        &format!("/api/automod/rules/{enforce_warn_id}"),
        Some(&mg_only_cookie),
        Some(serde_json::json!({
            "name": "Enforce Warn Rule",
            "rule_type": "keyword",
            "pattern": "warn-only-phrase",
            "tier": "enforce",
            "action": "ban",
            "track": "content"
        })),
    )
    .await;
    assert_eq!(st_esc, StatusCode::FORBIDDEN, "{esc_body}");

    // 3. Per-action permission scoping: TimeoutAdmin, KickAdmin, BanAdmin can only enforce their own action.
    let (st_to_ok, _) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&timeout_admin_cookie),
        Some(serde_json::json!({
            "name": "Enforce Timeout Rule",
            "rule_type": "keyword",
            "pattern": "timeout-trigger",
            "tier": "enforce",
            "action": "timeout",
            "action_duration_minutes": 10
        })),
    )
    .await;
    assert_eq!(st_to_ok, StatusCode::CREATED);

    let (st_to_ban_blocked, _) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&timeout_admin_cookie),
        Some(serde_json::json!({
            "name": "Timeout Admin Ban Attempt",
            "rule_type": "keyword",
            "pattern": "ban-trigger",
            "tier": "enforce",
            "action": "ban"
        })),
    )
    .await;
    assert_eq!(st_to_ban_blocked, StatusCode::FORBIDDEN);

    let (st_kick_ok, _) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&kick_admin_cookie),
        Some(serde_json::json!({
            "name": "Enforce Kick Rule",
            "rule_type": "keyword",
            "pattern": "kick-trigger",
            "tier": "enforce",
            "action": "kick"
        })),
    )
    .await;
    assert_eq!(st_kick_ok, StatusCode::CREATED);

    let (st_ban_ok, ban_rule) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&ban_admin_cookie),
        Some(serde_json::json!({
            "name": "Enforce Ban Rule",
            "rule_type": "keyword",
            "pattern": "scam-ban-trigger",
            "tier": "enforce",
            "action": "ban"
        })),
    )
    .await;
    assert_eq!(st_ban_ok, StatusCode::CREATED, "{ban_rule}");
    let enforce_ban_id = ban_rule["id"].as_i64().unwrap();

    // 4. MANAGE_GUILD-only admin CANNOT downgrade, disable, or delete an existing enforce/ban rule
    // (must check existing.action too!).
    let (st_downgrade, dg_body) = send_req(
        &app,
        Method::PUT,
        &format!("/api/automod/rules/{enforce_ban_id}"),
        Some(&mg_only_cookie),
        Some(serde_json::json!({
            "name": "Enforce Ban Rule",
            "rule_type": "keyword",
            "pattern": "scam-ban-trigger",
            "tier": "shadow",
            "action": "warn",
            "enabled": false
        })),
    )
    .await;
    assert_eq!(
        st_downgrade,
        StatusCode::FORBIDDEN,
        "MANAGE_GUILD-only admin must not downgrade enforce/ban rule: {dg_body}"
    );

    let (st_del_blocked, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/rules/{enforce_ban_id}"),
        Some(&mg_only_cookie),
        None,
    )
    .await;
    assert_eq!(st_del_blocked, StatusCode::FORBIDDEN);

    // 5. Full Administrator, Guild Owner, and Bot Owner all pass enforce/ban authority checks.
    let (st_full_prom, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{soft_ban_id}/promote"),
        Some(&full_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_full_prom, StatusCode::OK);

    let (st_owner_del, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/rules/{soft_ban_id}"),
        Some(&guild_owner_cookie),
        None,
    )
    .await;
    assert_eq!(st_owner_del, StatusCode::NO_CONTENT);

    // Offline Bot Owner still passes while offline regular admin fails closed with 403.
    let offline_state = test_state().await;
    let offline_app = build_router(offline_state.clone());
    let offline_admin_cookie = create_signed_session_cookie(
        &offline_state,
        "wa-off-adm",
        FULL_ADMIN_UID,
        true,
        true,
        true,
    )
    .await;
    let offline_owner_cookie = create_signed_session_cookie(
        &offline_state,
        "wa-off-own",
        BOT_OWNER_UID,
        true,
        true,
        true,
    )
    .await;
    let (st_off_adm, _) = send_req(
        &offline_app,
        Method::POST,
        "/api/automod/rules",
        Some(&offline_admin_cookie),
        Some(serde_json::json!({
            "name": "Offline Admin Ban",
            "rule_type": "keyword",
            "pattern": "offline-ban",
            "tier": "enforce",
            "action": "ban"
        })),
    )
    .await;
    assert_eq!(st_off_adm, StatusCode::FORBIDDEN);

    let (st_off_own, _) = send_req(
        &offline_app,
        Method::POST,
        "/api/automod/rules",
        Some(&offline_owner_cookie),
        Some(serde_json::json!({
            "name": "Offline Owner Ban",
            "rule_type": "keyword",
            "pattern": "offline-ban",
            "tier": "enforce",
            "action": "ban"
        })),
    )
    .await;
    assert_eq!(st_off_own, StatusCode::CREATED);
    let _ = bot_owner_cookie;
}

#[tokio::test]
async fn mod_02_decision_6b_non_admin_moderator_restricted_to_shadow_rules_only() {
    let state = test_state().await;
    attach_mock_discord_handle(&state).await;
    let app = build_router(state.clone());

    let mod_cookie =
        create_signed_session_cookie(&state, "wa-mod-6b", MOD_UID, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "wa-adm-6b", FULL_ADMIN_UID, true, true, true).await;

    // 1. Moderator CAN create, edit (staying shadow), and delete a shadow rule.
    let (st_create, shadow_rule) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Mod Shadow Rule",
            "rule_type": "keyword",
            "pattern": "draft-scam",
            "tier": "shadow",
            "action": "warn"
        })),
    )
    .await;
    assert_eq!(st_create, StatusCode::CREATED, "{shadow_rule}");
    let shadow_id = shadow_rule["id"].as_i64().unwrap();

    let (st_edit_shadow, edited_shadow) = send_req(
        &app,
        Method::PUT,
        &format!("/api/automod/rules/{shadow_id}"),
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Mod Shadow Rule Refined",
            "rule_type": "keyword",
            "pattern": "draft-scam, draft-phish",
            "tier": "shadow",
            "action": "warn",
            "enabled": true
        })),
    )
    .await;
    assert_eq!(st_edit_shadow, StatusCode::OK, "{edited_shadow}");
    assert_eq!(edited_shadow["name"], "Mod Shadow Rule Refined");

    // 2. Moderator CANNOT create rules in soft or enforce (even with action=warn).
    for tier in ["soft", "enforce"] {
        let (st, body) = send_req(
            &app,
            Method::POST,
            "/api/automod/rules",
            Some(&mod_cookie),
            Some(serde_json::json!({
                "name": format!("Mod {tier} bypass"),
                "rule_type": "keyword",
                "pattern": "scam",
                "tier": tier,
                "action": "warn"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "tier={tier}: {body}");
    }

    // 3. Moderator CANNOT transition a shadow rule to soft or enforce via PUT or POST /promote.
    for target_tier in ["soft", "enforce"] {
        let (st, body) = send_req(
            &app,
            Method::PUT,
            &format!("/api/automod/rules/{shadow_id}"),
            Some(&mod_cookie),
            Some(serde_json::json!({
                "name": "Mod Shadow Rule Refined",
                "rule_type": "keyword",
                "pattern": "draft-scam",
                "tier": target_tier,
                "action": "warn"
            })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "PUT shadow->{target_tier}: {body}"
        );
    }

    let (st_prom_shadow, body_prom_shadow) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{shadow_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st_prom_shadow, StatusCode::FORBIDDEN, "{body_prom_shadow}");

    // Moderator CAN still delete their shadow rule.
    let (st_del_shadow, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/rules/{shadow_id}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st_del_shadow, StatusCode::NO_CONTENT);

    // 4. Admin creates a soft rule and an enforce rule; non-admin Mod CANNOT edit, disable,
    //    downgrade, hijack, promote, or delete either one!
    let (st_soft, soft_rule) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "name": "Admin Soft Guard",
            "rule_type": "keyword",
            "pattern": "invite-spam",
            "tier": "soft",
            "action": "warn"
        })),
    )
    .await;
    assert_eq!(st_soft, StatusCode::CREATED, "{soft_rule}");
    let soft_id = soft_rule["id"].as_i64().unwrap();

    let (st_enf, enf_rule) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "name": "Admin Enforce Guard",
            "rule_type": "keyword",
            "pattern": "token-grabber",
            "tier": "enforce",
            "action": "ban"
        })),
    )
    .await;
    assert_eq!(st_enf, StatusCode::CREATED, "{enf_rule}");
    let enf_id = enf_rule["id"].as_i64().unwrap();

    // Try every MOD-02 attack vector against both soft and enforce rules:
    for (label, rule_id, body) in [
        (
            "downgrade soft->shadow",
            soft_id,
            serde_json::json!({
                "name": "Admin Soft Guard",
                "rule_type": "keyword",
                "pattern": "invite-spam",
                "tier": "shadow",
                "action": "warn"
            }),
        ),
        (
            "disable soft",
            soft_id,
            serde_json::json!({
                "name": "Admin Soft Guard",
                "rule_type": "keyword",
                "pattern": "invite-spam",
                "tier": "soft",
                "action": "warn",
                "enabled": false
            }),
        ),
        (
            "downgrade enforce->shadow + action=warn",
            enf_id,
            serde_json::json!({
                "name": "Admin Enforce Guard",
                "rule_type": "keyword",
                "pattern": "token-grabber",
                "tier": "shadow",
                "action": "warn",
                "enabled": false
            }),
        ),
        (
            "hijack enforce pattern to .* with action=warn",
            enf_id,
            serde_json::json!({
                "name": "Hijacked",
                "rule_type": "regex",
                "pattern": ".*",
                "tier": "enforce",
                "action": "warn",
                "exempt_channel_ids": []
            }),
        ),
    ] {
        let (st, resp) = send_req(
            &app,
            Method::PUT,
            &format!("/api/automod/rules/{rule_id}"),
            Some(&mod_cookie),
            Some(body),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{label}: {resp}");
    }

    // Blocked on promote (soft -> enforce) and delete (soft & enforce).
    let (st_prom_soft, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{soft_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st_prom_soft, StatusCode::FORBIDDEN);

    for rule_id in [soft_id, enf_id] {
        let (st_del, _) = send_req(
            &app,
            Method::DELETE,
            &format!("/api/automod/rules/{rule_id}"),
            Some(&mod_cookie),
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::FORBIDDEN);
    }

    // Verify DB state of both Admin rules is completely intact.
    let soft_after = db::automod::get_rule(&state.pool, GUILD_A, soft_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(soft_after.tier, "soft");
    assert!(soft_after.enabled);

    let enf_after = db::automod::get_rule(&state.pool, GUILD_A, enf_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(enf_after.tier, "enforce");
    assert_eq!(enf_after.action, "ban");
    assert_eq!(enf_after.pattern, "token-grabber");
    assert!(enf_after.enabled);
}

#[tokio::test]
async fn decision_6b_automod_proposals_full_lifecycle_rbac_and_validation() {
    let state = test_state().await;
    attach_mock_discord_handle(&state).await;
    let app = build_router(state.clone());

    let ww_cookie =
        create_signed_session_cookie(&state, "wa-prop-ww", WW_UID, false, false, true).await;
    let ww_other_cookie =
        create_signed_session_cookie(&state, "wa-prop-ww2", WW_OTHER_UID, false, false, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "wa-prop-mod", MOD_UID, false, true, false).await;
    let mg_only_cookie = create_signed_session_cookie(
        &state,
        "wa-prop-mg",
        MANAGE_GUILD_ONLY_UID,
        true,
        true,
        true,
    )
    .await;
    let ban_admin_cookie =
        create_signed_session_cookie(&state, "wa-prop-ban", BAN_ADMIN_UID, true, true, true).await;
    let full_admin_cookie =
        create_signed_session_cookie(&state, "wa-prop-adm", FULL_ADMIN_UID, true, true, true).await;

    // Seed 3 rules: shadow/ban, soft/warn, enforce/warn.
    let shadow_ban = db::automod::create_rule(
        &state.pool,
        GUILD_A,
        FULL_ADMIN_UID,
        &db::automod::AutomodRuleInput {
            name: "Crypto Phishing Shadow".into(),
            rule_type: "keyword".into(),
            pattern: "claim-free-eth".into(),
            config_json: serde_json::json!({}),
            tier: "shadow".into(),
            action: "ban".into(),
            action_duration_minutes: None,
            track: "conduct".into(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();
    let soft_warn = db::automod::create_rule(
        &state.pool,
        GUILD_A,
        FULL_ADMIN_UID,
        &db::automod::AutomodRuleInput {
            name: "Spam Link Soft".into(),
            rule_type: "keyword".into(),
            pattern: "bad-promo".into(),
            config_json: serde_json::json!({}),
            tier: "soft".into(),
            action: "warn".into(),
            action_duration_minutes: None,
            track: "content".into(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();
    let _enforce_warn = db::automod::create_rule(
        &state.pool,
        GUILD_A,
        FULL_ADMIN_UID,
        &db::automod::AutomodRuleInput {
            name: "Active Enforce Rule".into(),
            rule_type: "keyword".into(),
            pattern: "secret-pattern".into(),
            config_json: serde_json::json!({}),
            tier: "enforce".into(),
            action: "warn".into(),
            action_duration_minutes: None,
            track: "content".into(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();

    // 1. Welcome Wagon is blocked from Moderator-only /automod/rules but allowed on /automod/proposals
    //    and receives safe `eligible_rules` (shadow + soft only, no pattern or hit_count).
    let (st_ww_rules, _) = send_req(
        &app,
        Method::GET,
        "/api/automod/rules",
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(st_ww_rules, StatusCode::FORBIDDEN);

    let (st_ww_list, ww_list) = send_req(
        &app,
        Method::GET,
        "/api/automod/proposals",
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(st_ww_list, StatusCode::OK, "{ww_list}");
    assert_eq!(ww_list["proposals"].as_array().unwrap().len(), 0);
    let eligible = ww_list["eligible_rules"].as_array().unwrap();
    assert_eq!(eligible.len(), 2);
    assert_eq!(eligible[0]["id"], shadow_ban.id);
    assert_eq!(eligible[1]["id"], soft_warn.id);
    assert!(eligible[0].get("pattern").is_none());
    assert!(eligible[0].get("hit_count").is_none());

    // 2. Validation checks (rationale bounds, NUL bytes, unsafe/invalid regex, invalid tier progression).
    for (label, payload) in [
        (
            "short rationale",
            serde_json::json!({
                "proposal_kind": "promote_rule",
                "target_rule_id": shadow_ban.id,
                "proposed_tier": "soft",
                "rationale": "ok"
            }),
        ),
        (
            "oversized rationale",
            serde_json::json!({
                "proposal_kind": "promote_rule",
                "target_rule_id": shadow_ban.id,
                "proposed_tier": "soft",
                "rationale": "x".repeat(501)
            }),
        ),
        (
            "NUL byte in rationale",
            serde_json::json!({
                "proposal_kind": "promote_rule",
                "target_rule_id": shadow_ban.id,
                "proposed_tier": "soft",
                "rationale": "Bad\0rationale text"
            }),
        ),
        (
            "invalid regex in create_rule",
            serde_json::json!({
                "proposal_kind": "create_rule",
                "proposed_tier": "soft",
                "rationale": "Catches malformed scam links",
                "rule_payload": {
                    "name": "Broken Regex",
                    "rule_type": "regex",
                    "pattern": "[unclosed("
                }
            }),
        ),
        (
            "promote_rule to equal/lower tier",
            serde_json::json!({
                "proposal_kind": "promote_rule",
                "target_rule_id": soft_warn.id,
                "proposed_tier": "soft",
                "rationale": "Not actually higher"
            }),
        ),
        (
            "create_rule missing payload",
            serde_json::json!({
                "proposal_kind": "create_rule",
                "proposed_tier": "soft",
                "rationale": "Missing payload here"
            }),
        ),
    ] {
        let (st, body) = send_req(
            &app,
            Method::POST,
            "/api/automod/proposals",
            Some(&ww_cookie),
            Some(payload),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{label}: {body}");
    }

    let (st_bad_status, _) = send_req(
        &app,
        Method::GET,
        "/api/automod/proposals?status=invalid",
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(st_bad_status, StatusCode::BAD_REQUEST);

    // 3. Welcome Wagon submits a `create_rule` proposal -> another WW cannot withdraw -> proposer withdraws.
    let (st_p1, p1) = send_req(
        &app,
        Method::POST,
        "/api/automod/proposals",
        Some(&ww_cookie),
        Some(serde_json::json!({
            "proposal_kind": "create_rule",
            "proposed_tier": "soft",
            "rationale": "Newcomers keep getting pinged with fake gift card links in welcome chat.",
            "rule_payload": {
                "name": "Gift Card Scam Filter",
                "rule_type": "keyword",
                "pattern": "free steam gift, nitro claim",
                "action": "warn",
                "track": "content"
            }
        })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::CREATED, "{p1}");
    let p1_id = p1["id"].as_i64().unwrap();
    assert_eq!(p1["guild_id"], GUILD_A.to_string());
    assert_eq!(p1["proposed_by"], WW_UID.to_string());
    assert_eq!(p1["proposed_by_role"], "welcome_wagon");
    assert_eq!(p1["status"], "pending");
    assert_eq!(p1["rule_payload"]["tier"], "soft");

    // Non-admin (WW and Mod) blocked from approve & reject.
    for cookie in [&ww_cookie, &mod_cookie] {
        let (st_a, _) = send_req(
            &app,
            Method::POST,
            &format!("/api/automod/proposals/{p1_id}/approve"),
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(st_a, StatusCode::FORBIDDEN);
        let (st_r, _) = send_req(
            &app,
            Method::POST,
            &format!("/api/automod/proposals/{p1_id}/reject"),
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(st_r, StatusCode::FORBIDDEN);
    }

    // Non-proposer non-admin CANNOT withdraw another staffer's proposal.
    let (st_w_other, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/proposals/{p1_id}"),
        Some(&ww_other_cookie),
        None,
    )
    .await;
    assert_eq!(st_w_other, StatusCode::FORBIDDEN);

    let (st_w_mod, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/proposals/{p1_id}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st_w_mod, StatusCode::FORBIDDEN);

    // Proposer CAN withdraw their own pending proposal.
    let (st_w_self, w_self) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/proposals/{p1_id}"),
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(st_w_self, StatusCode::OK, "{w_self}");
    assert_eq!(w_self["proposal"]["status"], "withdrawn");

    // Second withdraw returns 409 Conflict.
    let (st_w_again, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/proposals/{p1_id}"),
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(st_w_again, StatusCode::CONFLICT);

    // 4. Moderator proposes a new `enforce`/`ban` rule:
    //    - MANAGE_GUILD-only admin is blocked (403) from approving it (SEC-02!).
    //    - Full Admin approves it -> atomically creates the rule & records enacted_rule_id.
    let (st_p2, p2) = send_req(
        &app,
        Method::POST,
        "/api/automod/proposals",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "proposal_kind": "create_rule",
            "proposed_tier": "enforce",
            "rationale": "Active botnet posting credential phishing domains across general channels.",
            "rule_payload": {
                "name": "Phishing Domain Ban",
                "rule_type": "link_filter",
                "pattern": "steal-discord.example",
                "config": { "mode": "blocklist" },
                "action": "ban",
                "track": "conduct"
            }
        })),
    )
    .await;
    assert_eq!(st_p2, StatusCode::CREATED, "{p2}");
    let p2_id = p2["id"].as_i64().unwrap();
    assert_eq!(p2["proposed_by_role"], "moderator");

    let (st_mg_app, mg_app_body) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/proposals/{p2_id}/approve"),
        Some(&mg_only_cookie),
        Some(serde_json::json!({ "review_note": "Trying without ban perm" })),
    )
    .await;
    assert_eq!(
        st_mg_app,
        StatusCode::FORBIDDEN,
        "MANAGE_GUILD-only admin must be blocked approving enforce/ban proposal: {mg_app_body}"
    );

    let (st_full_app, app_body) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/proposals/{p2_id}/approve"),
        Some(&full_admin_cookie),
        Some(serde_json::json!({ "review_note": "Confirmed active phishing wave; enacting." })),
    )
    .await;
    assert_eq!(st_full_app, StatusCode::OK, "{app_body}");
    assert_eq!(app_body["proposal"]["status"], "approved");
    assert_eq!(
        app_body["proposal"]["reviewed_by"],
        FULL_ADMIN_UID.to_string()
    );
    assert_eq!(
        app_body["proposal"]["review_note"],
        "Confirmed active phishing wave; enacting."
    );
    let enacted_id = app_body["rule"]["id"].as_i64().unwrap();
    assert_eq!(app_body["proposal"]["enacted_rule_id"], enacted_id);
    assert_eq!(app_body["rule"]["tier"], "enforce");
    assert_eq!(app_body["rule"]["action"], "ban");

    // Re-approving returns 409 Conflict.
    let (st_reapp, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/proposals/{p2_id}/approve"),
        Some(&full_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_reapp, StatusCode::CONFLICT);

    // 5. Welcome Wagon proposes promoting `shadow_ban` (`shadow` -> `enforce`, action = `ban`):
    //    - MANAGE_GUILD-only admin blocked (403)
    //    - Ban Admin (`MANAGE_GUILD | BAN_MEMBERS`) approves -> promotes rule to `enforce`!
    let (st_p3, p3) = send_req(
        &app,
        Method::POST,
        "/api/automod/proposals",
        Some(&ww_cookie),
        Some(serde_json::json!({
            "proposal_kind": "promote_rule",
            "target_rule_id": shadow_ban.id,
            "proposed_tier": "enforce",
            "rationale": "Zero false positives in shadow logs over 7 days."
        })),
    )
    .await;
    assert_eq!(st_p3, StatusCode::CREATED, "{p3}");
    let p3_id = p3["id"].as_i64().unwrap();
    assert_eq!(p3["target_rule_name"], "Crypto Phishing Shadow");

    let (st_mg_prom, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/proposals/{p3_id}/approve"),
        Some(&mg_only_cookie),
        None,
    )
    .await;
    assert_eq!(st_mg_prom, StatusCode::FORBIDDEN);

    let (st_ban_prom, ban_prom) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/proposals/{p3_id}/approve"),
        Some(&ban_admin_cookie),
        Some(serde_json::json!({ "review_note": "Approved promotion to enforce" })),
    )
    .await;
    assert_eq!(st_ban_prom, StatusCode::OK, "{ban_prom}");
    assert_eq!(ban_prom["proposal"]["status"], "approved");
    assert_eq!(ban_prom["proposal"]["enacted_rule_id"], shadow_ban.id);
    assert_eq!(ban_prom["rule"]["id"], shadow_ban.id);
    assert_eq!(ban_prom["rule"]["tier"], "enforce");

    // 6. Moderator proposes promoting `soft_warn` -> Admin rejects with review note.
    let (st_p4, p4) = send_req(
        &app,
        Method::POST,
        "/api/automod/proposals",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "proposal_kind": "promote_rule",
            "target_rule_id": soft_warn.id,
            "proposed_tier": "enforce",
            "rationale": "Seeing occasional repeated spam links."
        })),
    )
    .await;
    assert_eq!(st_p4, StatusCode::CREATED, "{p4}");
    let p4_id = p4["id"].as_i64().unwrap();

    let (st_rej, rej_body) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/proposals/{p4_id}/reject"),
        Some(&mg_only_cookie),
        Some(serde_json::json!({ "review_note": "Keep in soft mode for another week." })),
    )
    .await;
    assert_eq!(st_rej, StatusCode::OK, "{rej_body}");
    assert_eq!(rej_body["proposal"]["status"], "rejected");
    assert_eq!(
        rej_body["proposal"]["review_note"],
        "Keep in soft mode for another week."
    );
    let soft_still = db::automod::get_rule(&state.pool, GUILD_A, soft_warn.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(soft_still.tier, "soft");

    // 7. Admin can withdraw another staff member's pending proposal, and status filters work.
    let (st_p5, p5) = send_req(
        &app,
        Method::POST,
        "/api/automod/proposals",
        Some(&ww_cookie),
        Some(serde_json::json!({
            "proposal_kind": "promote_rule",
            "target_rule_id": soft_warn.id,
            "proposed_tier": "enforce",
            "rationale": "Duplicate suggestion to test admin withdraw."
        })),
    )
    .await;
    assert_eq!(st_p5, StatusCode::CREATED, "{p5}");
    let p5_id = p5["id"].as_i64().unwrap();

    let (st_adm_w, adm_w) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/automod/proposals/{p5_id}"),
        Some(&full_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_adm_w, StatusCode::OK, "{adm_w}");
    assert_eq!(adm_w["proposal"]["status"], "withdrawn");

    let (st_all, all_resp) = send_req(
        &app,
        Method::GET,
        "/api/automod/proposals?status=all",
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(st_all, StatusCode::OK, "{all_resp}");
    assert_eq!(all_resp["proposals"].as_array().unwrap().len(), 5);

    // 8. Verify Unified Admin Audit Log recorded all four lifecycle actions.
    let audit_actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM admin_audit_logs WHERE guild_id = $1 AND category = 'automod'",
    )
    .bind(GUILD_A as i64)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    for expected in [
        "automod.proposal_created",
        "automod.proposal_approved",
        "automod.proposal_rejected",
        "automod.proposal_withdrawn",
    ] {
        assert!(
            audit_actions.iter().any(|a| a == expected),
            "missing audit action `{expected}` in {audit_actions:?}"
        );
    }
}

#[tokio::test]
async fn decision_6b_proposals_cross_guild_isolation_and_pending_cap() {
    let state = test_state().await;
    db::guilds::upsert_guild(&state.pool, GUILD_A, "Guild A", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&state.pool, GUILD_B, "Guild B", None, false)
        .await
        .unwrap();
    let app = build_router(state.clone());

    let guild_a_admin =
        create_signed_session_cookie(&state, "wa-iso-ga", FULL_ADMIN_UID, true, true, true).await;
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &db::sessions::hash_session_token("wa-iso-ga"),
        GUILD_A,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();

    let guild_b_admin =
        create_signed_session_cookie(&state, "wa-iso-gb", GUILD_B_ADMIN_UID, true, true, true)
            .await;
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &db::sessions::hash_session_token("wa-iso-gb"),
        GUILD_B,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();

    // Create a shadow rule and a pending proposal in Guild A.
    let rule_a = db::automod::create_rule(
        &state.pool,
        GUILD_A,
        FULL_ADMIN_UID,
        &db::automod::AutomodRuleInput {
            name: "Guild A Shadow".into(),
            rule_type: "keyword".into(),
            pattern: "guild-a-only".into(),
            config_json: serde_json::json!({}),
            tier: "shadow".into(),
            action: "warn".into(),
            action_duration_minutes: None,
            track: "content".into(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();

    let (st_a, prop_a) = send_req(
        &app,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/automod/proposals"),
        Some(&guild_a_admin),
        Some(serde_json::json!({
            "proposal_kind": "promote_rule",
            "target_rule_id": rule_a.id,
            "proposed_tier": "soft",
            "rationale": "Promote Guild A rule to soft mode."
        })),
    )
    .await;
    assert_eq!(st_a, StatusCode::CREATED, "{prop_a}");
    let prop_a_id = prop_a["id"].as_i64().unwrap();

    // Guild B admin cannot see Guild A proposals or eligible rules.
    let (st_gb_list, gb_list) = send_req(
        &app,
        Method::GET,
        &format!("/api/guilds/{GUILD_B}/automod/proposals?status=all"),
        Some(&guild_b_admin),
        None,
    )
    .await;
    assert_eq!(st_gb_list, StatusCode::OK, "{gb_list}");
    assert!(gb_list["proposals"].as_array().unwrap().is_empty());
    assert!(gb_list["eligible_rules"].as_array().unwrap().is_empty());

    // Guild B admin cannot reference Guild A's rule in a Guild B proposal (404).
    let (st_gb_ref, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/guilds/{GUILD_B}/automod/proposals"),
        Some(&guild_b_admin),
        Some(serde_json::json!({
            "proposal_kind": "promote_rule",
            "target_rule_id": rule_a.id,
            "proposed_tier": "soft",
            "rationale": "Cross-guild reference attempt."
        })),
    )
    .await;
    assert_eq!(st_gb_ref, StatusCode::NOT_FOUND);

    // Guild B admin cannot approve, reject, or withdraw Guild A's proposal (404).
    for (method, path) in [
        (
            Method::POST,
            format!("/api/guilds/{GUILD_B}/automod/proposals/{prop_a_id}/approve"),
        ),
        (
            Method::POST,
            format!("/api/guilds/{GUILD_B}/automod/proposals/{prop_a_id}/reject"),
        ),
        (
            Method::DELETE,
            format!("/api/guilds/{GUILD_B}/automod/proposals/{prop_a_id}"),
        ),
    ] {
        let (st, body) = send_req(&app, method, &path, Some(&guild_b_admin), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}: {body}");
    }

    // Pending proposal cap (50 per guild): Guild B can submit 50, 51st fails with 409 Conflict.
    for i in 0..db::automod::MAX_PENDING_PROPOSALS_PER_GUILD {
        let (st, body) = send_req(
            &app,
            Method::POST,
            &format!("/api/guilds/{GUILD_B}/automod/proposals"),
            Some(&guild_b_admin),
            Some(serde_json::json!({
                "proposal_kind": "create_rule",
                "proposed_tier": "soft",
                "rationale": format!("Pending proposal slot #{i}"),
                "rule_payload": {
                    "name": format!("Cap Rule {i}"),
                    "rule_type": "keyword",
                    "pattern": format!("cap-term-{i}"),
                    "action": "warn"
                }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "slot {i}: {body}");
    }

    let (st_cap, cap_body) = send_req(
        &app,
        Method::POST,
        &format!("/api/guilds/{GUILD_B}/automod/proposals"),
        Some(&guild_b_admin),
        Some(serde_json::json!({
            "proposal_kind": "create_rule",
            "proposed_tier": "soft",
            "rationale": "51st pending proposal should be capped",
            "rule_payload": {
                "name": "Cap Overflow",
                "rule_type": "keyword",
                "pattern": "overflow-term",
                "action": "warn"
            }
        })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::CONFLICT, "{cap_body}");
}
