mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use serenity::model::channel::ChannelType;
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api::build_router;
use wlm_discord_bot::bot::ask_mod::sla::{
    EVENT_ASK_MOD_SLA, build_sla_allowed_mentions, build_sla_reminder_card,
    run_ask_mod_sla_sweep_for_guild,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::AdminAuditFilter;
use wlm_discord_bot::db::ask_mod::{
    self, AskModSettingsUpdate, AskModSlaSettingsUpdate, NewAskModInquiry,
};
use wlm_discord_bot::db::rehearsal::ShadowEventFilter;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::state::AppState;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, create_signed_session_cookie, mock_discord_channel,
    mock_discord_member, mock_discord_role, test_pool,
};

const GUILD_A: u64 = 1_610_000_000_000_000_001;

const GUILD_B: u64 = 1_610_000_000_000_000_002;
const BOT_UID: u64 = 1_610_000_000_000_000_900;
const OWNER_UID: u64 = 1_610_000_000_000_000_901;
const AUTHOR_UID: u64 = 1_610_000_000_000_000_101;
const AUTHOR_UID_2: u64 = 1_610_000_000_000_000_102;
const MOD_UID: u64 = 1_610_000_000_000_000_201;
const ADMIN_UID: u64 = 1_610_000_000_000_000_202;

const ROLE_BOT: u64 = 1_610_000_000_000_001_000;
const ROLE_SLA_PING: u64 = 1_610_000_000_000_001_001;
const ROLE_ADMIN: u64 = 1_610_000_000_000_001_002;
const ROLE_FOREIGN: u64 = 1_610_000_000_000_001_999;

const CH_PARENT: u64 = 1_610_000_000_000_002_001;
const CH_SLA_ALERT: u64 = 1_610_000_000_000_002_002;
const CH_MOD_LOG: u64 = 1_610_000_000_000_002_003;
const CH_FOREIGN: u64 = 1_610_000_000_000_002_999;

fn test_app_config(guild_ids: &[u64]) -> AppConfig {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_ids[0].to_string());
    env.insert(
        "ALLOWED_GUILD_IDS".into(),
        guild_ids
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(","),
    );
    env.insert(
        "DASHBOARD_ORIGIN".into(),
        "https://staff.example.com".into(),
    );
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    AppConfig::from_map(&env)
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header(header::ORIGIN, "https://staff.example.com")
        .header("x-requested-with", "fetch");
    let req = if let Some(val) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        builder.body(Body::from(val.to_string())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

fn base_settings_update() -> AskModSettingsUpdate {
    AskModSettingsUpdate {
        enabled: true,
        parent_channel_id: Some(CH_PARENT),
        staff_alert_channel_id: None,
        ping_role_ids: vec![ROLE_SLA_PING.to_string()],
        max_open_per_user: 10,
        cooldown_minutes: 0,
        auto_archive_minutes: 4320,
        welcome_message: None,
        dm_on_close: true,
    }
}

async fn spawn_mock_discord() -> MockDiscordServer {
    let guild_a = MockDiscordGuildSpec {
        guild_id: GUILD_A,
        name: "Northwind Primary".to_string(),
        owner_id: OWNER_UID,
        features: vec!["COMMUNITY".to_string()],
        rules_channel_id: None,
        roles: vec![
            mock_discord_role(
                GUILD_A,
                GUILD_A,
                "@everyone",
                0,
                Permissions::VIEW_CHANNEL,
                false,
            ),
            mock_discord_role(
                GUILD_A,
                ROLE_BOT,
                "WLMN Bot",
                10,
                Permissions::ADMINISTRATOR,
                true,
            ),
            mock_discord_role(
                GUILD_A,
                ROLE_SLA_PING,
                "Moderators",
                5,
                Permissions::MODERATE_MEMBERS | Permissions::MANAGE_MESSAGES,
                false,
            ),
            mock_discord_role(
                GUILD_A,
                ROLE_ADMIN,
                "Server Admins",
                8,
                Permissions::ADMINISTRATOR,
                false,
            ),
        ],
        channels: vec![
            mock_discord_channel(
                GUILD_A,
                CH_PARENT,
                ChannelType::Text,
                "ask-a-mod",
                None,
                1,
                vec![],
            ),
            mock_discord_channel(
                GUILD_A,
                CH_SLA_ALERT,
                ChannelType::Text,
                "sla-alerts",
                None,
                2,
                vec![],
            ),
            mock_discord_channel(
                GUILD_A,
                CH_MOD_LOG,
                ChannelType::Text,
                "mod-log",
                None,
                3,
                vec![],
            ),
        ],
        members: vec![
            mock_discord_member(GUILD_A, BOT_UID, "WLMN Bot", &[ROLE_BOT]),
            mock_discord_member(GUILD_A, AUTHOR_UID, "Alex", &[]),
            mock_discord_member(GUILD_A, AUTHOR_UID_2, "Jordan", &[]),
            mock_discord_member(GUILD_A, MOD_UID, "ModSam", &[ROLE_SLA_PING]),
            mock_discord_member(GUILD_A, ADMIN_UID, "AdminAda", &[ROLE_ADMIN]),
        ],
    };

    let guild_b = MockDiscordGuildSpec {
        guild_id: GUILD_B,
        name: "Sister Guild".to_string(),
        owner_id: OWNER_UID,
        features: vec!["COMMUNITY".to_string()],
        rules_channel_id: None,
        roles: vec![
            mock_discord_role(
                GUILD_B,
                GUILD_B,
                "@everyone",
                0,
                Permissions::VIEW_CHANNEL,
                false,
            ),
            mock_discord_role(
                GUILD_B,
                ROLE_FOREIGN,
                "Sister Mods",
                5,
                Permissions::MANAGE_MESSAGES,
                false,
            ),
        ],
        channels: vec![mock_discord_channel(
            GUILD_B,
            CH_FOREIGN,
            ChannelType::Text,
            "sister-mod-log",
            None,
            1,
            vec![],
        )],
        members: vec![mock_discord_member(GUILD_B, BOT_UID, "WLMN Bot", &[])],
    };

    MockDiscordServer::spawn(BOT_UID, vec![guild_a, guild_b]).await
}

async fn backdate_thread(pool: &sqlx::PgPool, inquiry_id: i64, minutes_ago: i64) {
    let ts =
        (Utc::now() - Duration::minutes(minutes_ago)).to_rfc3339_opts(SecondsFormat::Secs, true);
    sqlx::query("UPDATE ask_mod_threads SET created_at = $1, last_message_at = $1 WHERE id = $2")
        .bind(&ts)
        .bind(inquiry_id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn private_thread_lookup_preserves_database_errors() {
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/postgres").unwrap();
    pool.close().await;
    assert!(
        ask_mod::is_inquiry_thread(&pool, GUILD_A, 42)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn db_overdue_detection_skips_claimed_closed_and_young_threads_and_reopen_resets_reminder() {
    let pool = test_pool().await;

    // Configure SLA settings and verify base `upsert_settings` preserves them.
    let saved = ask_mod::upsert_settings_with_sla(
        &pool,
        GUILD_A,
        &base_settings_update(),
        &AskModSlaSettingsUpdate {
            sla_reminder_enabled: true,
            sla_minutes: 60,
            sla_alert_channel_id: Some(CH_SLA_ALERT),
            sla_alert_role_id: Some(ROLE_SLA_PING),
        },
    )
    .await
    .unwrap();
    assert!(saved.sla_reminder_enabled);
    assert_eq!(saved.sla_minutes, 60);
    assert_eq!(saved.sla_alert_channel_id, Some(CH_SLA_ALERT as i64));
    assert_eq!(saved.sla_alert_role_id, Some(ROLE_SLA_PING as i64));

    let after_legacy_upsert = ask_mod::upsert_settings(&pool, GUILD_A, &base_settings_update())
        .await
        .unwrap();
    assert!(
        after_legacy_upsert.sla_reminder_enabled,
        "legacy upsert_settings must preserve existing SLA fields"
    );
    assert_eq!(after_legacy_upsert.sla_minutes, 60);
    assert_eq!(
        after_legacy_upsert.sla_alert_channel_id,
        Some(CH_SLA_ALERT as i64)
    );
    assert_eq!(
        after_legacy_upsert.sla_alert_role_id,
        Some(ROLE_SLA_PING as i64)
    );

    // Enable Ask a Mod on Guild B to test strict guild isolation.
    ask_mod::upsert_settings(&pool, GUILD_B, &base_settings_update())
        .await
        .unwrap();

    // 1. Overdue open unclaimed thread (90m old) -> eligible.
    let overdue = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "question",
            subject: "Need help with event access",
            initial_message: "Could a mod check why I cannot see the craft-night channel?",
            parent_channel_id: CH_PARENT,
            thread_id: 9_100_001,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, overdue.id, 90).await;
    assert!(
        ask_mod::is_inquiry_thread(&pool, GUILD_A, overdue.thread_id as u64)
            .await
            .unwrap()
    );
    assert!(
        !ask_mod::is_inquiry_thread(&pool, GUILD_B, overdue.thread_id as u64)
            .await
            .unwrap()
    );

    // 2. Young open unclaimed thread (15m old) -> NOT overdue.
    let young = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "question",
            subject: "Quick nickname question",
            initial_message: "Just opened this a few minutes ago.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_100_002,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, young.id, 15).await;

    // 3. Old claimed thread (120m old) -> skipped.
    let claimed = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "concern",
            subject: "Already claimed concern",
            initial_message: "A moderator already picked this up.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_100_003,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, claimed.id, 120).await;
    ask_mod::claim_inquiry(&pool, GUILD_A, claimed.id, Some(MOD_UID), None)
        .await
        .unwrap();

    // 4. Old closed thread (180m old) -> skipped.
    let closed = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "other",
            subject: "Already resolved inquiry",
            initial_message: "This one has already been closed.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_100_004,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, closed.id, 180).await;
    ask_mod::close_inquiry(&pool, GUILD_A, closed.id, MOD_UID, true, Some("Handled"))
        .await
        .unwrap();

    // 5. Overdue thread in Guild B -> never returned for Guild A.
    let other_guild = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_B,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "question",
            subject: "Guild B overdue thread",
            initial_message: "Belongs to Sister Guild.",
            parent_channel_id: CH_FOREIGN,
            thread_id: 9_200_001,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, other_guild.id, 120).await;

    let now = Utc::now();
    let cutoff_iso = (now - Duration::minutes(60)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let now_iso = now.to_rfc3339_opts(SecondsFormat::Secs, true);

    let list = ask_mod::list_sla_overdue_unclaimed_threads(&pool, GUILD_A, &cutoff_iso)
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, overdue.id);
    assert!(list[0].sla_reminded_at.is_none());

    // Atomic single-fire claim: racing callers can only win ONCE.
    let (r1, r2, r3) = tokio::join!(
        ask_mod::claim_sla_reminder(&pool, GUILD_A, overdue.id, &now_iso),
        ask_mod::claim_sla_reminder(&pool, GUILD_A, overdue.id, &now_iso),
        ask_mod::claim_sla_reminder(&pool, GUILD_A, overdue.id, &now_iso),
    );
    let wins = [r1.unwrap(), r2.unwrap(), r3.unwrap()]
        .into_iter()
        .filter(|&w| w)
        .count();
    assert_eq!(
        wins, 1,
        "exactly one concurrent caller may reserve a delivery attempt"
    );

    // Claimed and closed threads cannot be claimed for SLA reminders either.
    assert!(
        !ask_mod::claim_sla_reminder(&pool, GUILD_A, claimed.id, &now_iso)
            .await
            .unwrap()
    );
    assert!(
        !ask_mod::claim_sla_reminder(&pool, GUILD_A, closed.id, &now_iso)
            .await
            .unwrap()
    );

    let after_claim = ask_mod::list_sla_overdue_unclaimed_threads(&pool, GUILD_A, &cutoff_iso)
        .await
        .unwrap();
    assert!(after_claim.is_empty());

    let fetched = ask_mod::get_inquiry(&pool, GUILD_A, overdue.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fetched.sla_delivery_status, "unconfirmed");
    assert!(fetched.sla_reminded_at.is_none());
    assert!(
        !ask_mod::finish_sla_reminder(&pool, GUILD_A, overdue.id, "stale attempt", true)
            .await
            .unwrap()
    );
    assert!(
        ask_mod::finish_sla_reminder(&pool, GUILD_A, overdue.id, &now_iso, true)
            .await
            .unwrap()
    );
    let delivered = ask_mod::get_inquiry(&pool, GUILD_A, overdue.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(delivered.sla_delivery_status, "sent");
    assert!(delivered.sla_reminded_at.is_some());

    // Closing and reopening the thread resets `sla_reminded_at = NULL`.
    ask_mod::close_inquiry(
        &pool,
        GUILD_A,
        overdue.id,
        MOD_UID,
        true,
        Some("Closing temporarily"),
    )
    .await
    .unwrap();
    let reopened = ask_mod::reopen_inquiry(&pool, GUILD_A, overdue.id)
        .await
        .unwrap();
    assert_eq!(reopened.status, "open");
    assert_eq!(reopened.sla_reminded_at, None);
    assert_eq!(reopened.sla_delivery_status, "pending");

    let after_reopen = ask_mod::list_sla_overdue_unclaimed_threads(&pool, GUILD_A, &cutoff_iso)
        .await
        .unwrap();
    assert_eq!(after_reopen.len(), 1);
    assert_eq!(after_reopen[0].id, overdue.id);

    let (first, second) = tokio::join!(
        ask_mod::claim_inquiry(&pool, GUILD_A, overdue.id, Some(MOD_UID), None),
        ask_mod::claim_inquiry(&pool, GUILD_A, overdue.id, Some(AUTHOR_UID_2), None),
    );
    assert_ne!(
        first.is_ok(),
        second.is_ok(),
        "only one initial claim may win"
    );
    let owner = first.or(second).unwrap().claimed_by.unwrap() as u64;
    assert!(
        ask_mod::claim_inquiry(&pool, GUILD_A, overdue.id, Some(owner), None)
            .await
            .is_err()
    );
    assert_eq!(
        ask_mod::get_inquiry(&pool, GUILD_A, overdue.id)
            .await
            .unwrap()
            .unwrap()
            .claimed_by,
        Some(owner as i64)
    );
}

#[tokio::test]
async fn sla_sweep_live_delivery_scopes_mentions_and_retries_only_confirmed_rejections() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Northwind Primary", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Sister Guild", None, true)
        .await
        .unwrap();

    db::settings::upsert_guild_settings(
        &pool,
        GUILD_A,
        &UpdateGuildSettings {
            mod_log_channel_id: Some(CH_MOD_LOG),
            rehearsal_mode: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    ask_mod::upsert_settings_with_sla(
        &pool,
        GUILD_A,
        &base_settings_update(),
        &AskModSlaSettingsUpdate {
            sla_reminder_enabled: true,
            sla_minutes: 30,
            sla_alert_channel_id: Some(CH_SLA_ALERT),
            sla_alert_role_id: Some(ROLE_SLA_PING),
        },
    )
    .await
    .unwrap();

    let state = AppState::new(
        pool.clone(),
        test_app_config(&[GUILD_A, GUILD_B]),
        Vec::new(),
        CancellationToken::new(),
    );
    let mock = spawn_mock_discord().await;
    mock.attach_to(&state).await;

    // Create an overdue unclaimed thread (75m old).
    let inq1 = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "rule_clarification",
            subject: "Can I post my community zine?",
            initial_message: "Wanting to confirm if free zines are okay in #showcase.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_300_001,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, inq1.id, 75).await;

    // 1. Live sweep delivers 1 Components V2 warning card to CH_SLA_ALERT with scoped role ping.
    let sent = run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await;
    assert_eq!(sent, 1);

    let reqs = mock.recorded_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(
        reqs[0].path,
        format!("/api/v10/channels/{CH_SLA_ALERT}/messages")
    );

    let body_str = serde_json::to_string(&reqs[0].body).unwrap();
    assert!(
        body_str.contains("⏰"),
        "card must include non-color clock glyph"
    );
    assert!(body_str.contains("Unclaimed (Open)"));
    assert!(!body_str.contains("Can I post my community zine?"));
    assert!(!body_str.contains("free zines"));
    assert!(
        body_str.contains(&format!("https://discord.com/channels/{GUILD_A}/9300001")),
        "card must link to the private Discord thread"
    );
    assert!(
        body_str.contains(&format!("<@&{ROLE_SLA_PING}>")),
        "card must include the configured SLA alert role mention"
    );
    assert!(
        !body_str.contains('—') && !body_str.contains('–'),
        "SLA card must not contain em/en dashes"
    );

    // Explicit `allowed_mentions`: ONLY the configured role ID is permitted.
    let allowed = &reqs[0].body["allowed_mentions"];
    assert_eq!(allowed["roles"], json!([ROLE_SLA_PING.to_string()]));
    assert!(allowed.get("users").is_none() || allowed["users"] == json!([]));
    assert!(allowed.get("parse").is_none() || allowed["parse"] == json!([]));

    // DB now records `sla_reminded_at`.
    let inq1_after = ask_mod::get_inquiry(&pool, GUILD_A, inq1.id)
        .await
        .unwrap()
        .unwrap();
    assert!(inq1_after.sla_reminded_at.is_some());

    // 2. Immediate second sweep is a no-op (single-fire guarantee).
    mock.clear_requests();
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 0);
    assert!(mock.recorded_requests().is_empty());

    // 3. Fallback to `mod_log_channel_id` when `sla_alert_channel_id` is None and no role ping.
    ask_mod::update_sla_settings(
        &pool,
        GUILD_A,
        &AskModSlaSettingsUpdate {
            sla_reminder_enabled: true,
            sla_minutes: 30,
            sla_alert_channel_id: None,
            sla_alert_role_id: None,
        },
    )
    .await
    .unwrap();

    let inq2 = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID_2,
            author_name: "Jordan",
            topic: "role_access",
            subject: "Role picker missing craft role",
            initial_message: "Looking for the fiber arts role.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_300_002,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, inq2.id, 45).await;

    // 3a. Confirmed permission rejection is visible and retryable after the backoff.
    mock.add_failing_route(
        "POST",
        &format!("/channels/{CH_MOD_LOG}/messages"),
        StatusCode::FORBIDDEN,
    );
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 0);
    let failed = ask_mod::get_inquiry(&pool, GUILD_A, inq2.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        failed.sla_reminded_at.is_none(),
        "Rejected sends must never be marked delivered"
    );

    assert_eq!(failed.sla_delivery_status, "failed");
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 0);
    sqlx::query("UPDATE ask_mod_threads SET sla_retry_at = now() WHERE id = $1")
        .bind(inq2.id)
        .execute(&pool)
        .await
        .unwrap();

    mock.clear_failing_routes();
    mock.clear_requests();
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 1);
    let fallback_reqs = mock.recorded_requests();
    assert_eq!(fallback_reqs.len(), 1);
    assert_eq!(
        fallback_reqs[0].path,
        format!("/api/v10/channels/{CH_MOD_LOG}/messages")
    );
    let fallback_allowed = &fallback_reqs[0].body["allowed_mentions"];
    assert!(fallback_allowed.get("roles").is_none() || fallback_allowed["roles"] == json!([]));
    assert!(fallback_allowed.get("users").is_none() || fallback_allowed["users"] == json!([]));

    // An ambiguous delivery must never be reported as sent or duplicated next sweep.
    ask_mod::close_inquiry(&pool, GUILD_A, inq2.id, MOD_UID, true, None)
        .await
        .unwrap();
    ask_mod::reopen_inquiry(&pool, GUILD_A, inq2.id)
        .await
        .unwrap();
    mock.add_failing_route(
        "POST",
        &format!("/channels/{CH_MOD_LOG}/messages"),
        StatusCode::SERVICE_UNAVAILABLE,
    );
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 0);
    let unknown = ask_mod::get_inquiry(&pool, GUILD_A, inq2.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unknown.sla_delivery_status, "unconfirmed");
    assert!(unknown.sla_reminded_at.is_none());
    mock.clear_failing_routes();
    mock.clear_requests();
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 0);
    assert!(mock.recorded_requests().is_empty());

    // 4. Foreign-guild alert channel is rejected fail-closed with zero posts and zero DB mutation.
    ask_mod::update_sla_settings(
        &pool,
        GUILD_A,
        &AskModSlaSettingsUpdate {
            sla_reminder_enabled: true,
            sla_minutes: 30,
            sla_alert_channel_id: Some(CH_FOREIGN),
            sla_alert_role_id: None,
        },
    )
    .await
    .unwrap();
    let inq3 = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "question",
            subject: "Foreign channel guard test",
            initial_message: "Should never post into Sister Guild channel.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_300_003,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, inq3.id, 60).await;

    mock.clear_requests();
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 0);
    assert!(
        mock.recorded_requests().iter().all(|r| r.method != "POST"),
        "must never POST to a channel outside the guild"
    );
    let inq3_after = ask_mod::get_inquiry(&pool, GUILD_A, inq3.id)
        .await
        .unwrap()
        .unwrap();
    assert!(inq3_after.sla_reminded_at.is_none());

    // 5. Runtime guild state cleanup removes per-guild SLA lock.
    assert!(state.ask_mod_sla_locks.contains_key(&GUILD_A));
    state.cleanup_guild_runtime_state(GUILD_A);
    assert!(!state.ask_mod_sla_locks.contains_key(&GUILD_A));
}

#[tokio::test]
async fn sla_sweep_rehearsal_mode_performs_zero_discord_writes_and_logs_debounced_warning() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Northwind Primary", None, true)
        .await
        .unwrap();

    db::settings::upsert_guild_settings(
        &pool,
        GUILD_A,
        &UpdateGuildSettings {
            mod_log_channel_id: Some(CH_MOD_LOG),
            rehearsal_mode: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    db::settings::set_rehearsal_mode(&pool, GUILD_A, true)
        .await
        .unwrap();

    ask_mod::upsert_settings_with_sla(
        &pool,
        GUILD_A,
        &base_settings_update(),
        &AskModSlaSettingsUpdate {
            sla_reminder_enabled: true,
            sla_minutes: 30,
            sla_alert_channel_id: Some(CH_SLA_ALERT),
            sla_alert_role_id: Some(ROLE_SLA_PING),
        },
    )
    .await
    .unwrap();

    let state = AppState::new(
        pool.clone(),
        test_app_config(&[GUILD_A]),
        Vec::new(),
        CancellationToken::new(),
    );
    let mock = spawn_mock_discord().await;
    mock.attach_to(&state).await;

    let overdue = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "concern",
            subject: "Rehearsal mode SLA verification",
            initial_message: "This thread must only produce a shadow log event while rehearsing.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_400_001,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, overdue.id, 95).await;

    // Ensure clean debounce state for GUILD_A before running sweep.
    wlm_discord_bot::bot::rehearsal::cleanup_guild_state(GUILD_A);

    let sent = run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await;
    assert_eq!(sent, 0);
    assert!(
        mock.recorded_requests().is_empty(),
        "Rehearsal Mode must perform ZERO Discord HTTP requests"
    );

    // `sla_reminded_at` MUST remain NULL so live mode will still notify after Go Live.
    let reloaded = ask_mod::get_inquiry(&pool, GUILD_A, overdue.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        reloaded.sla_reminded_at.is_none(),
        "Rehearsal Mode must never mutate sla_reminded_at"
    );

    // Shadow event recorded with severity = "warning" and event_type = "ask_mod_sla".
    let (events, total) = db::rehearsal::list_shadow_events(
        &pool,
        GUILD_A,
        &ShadowEventFilter {
            event_type: Some(EVENT_ASK_MOD_SLA.to_string()),
            severity: Some("warning".to_string()),
            q: None,
            limit: 10,
            offset: 0,
        },
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].severity, "warning");
    assert_eq!(events[0].channel_id, Some(CH_SLA_ALERT as i64));
    assert!(events[0].summary.contains("#sla-alerts"));
    assert!(
        !events[0]
            .planned_actions_json
            .contains("Rehearsal mode SLA verification")
    );
    assert!(
        events[0]
            .blocked_reason
            .as_deref()
            .unwrap_or("")
            .contains("Rehearsal Mode")
    );

    // Second sweep immediately afterward is debounced -> still 1 shadow event row and 0 Discord calls.
    assert_eq!(run_ask_mod_sla_sweep_for_guild(&state, GUILD_A).await, 0);
    assert!(mock.recorded_requests().is_empty());
    let (_, total_after_second) = db::rehearsal::list_shadow_events(
        &pool,
        GUILD_A,
        &ShadowEventFilter {
            event_type: Some(EVENT_ASK_MOD_SLA.to_string()),
            severity: Some("warning".to_string()),
            q: None,
            limit: 10,
            offset: 0,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        total_after_second, 1,
        "rehearsal shadow event must be debounced across rapid ticks"
    );
}

#[tokio::test]
async fn api_ask_mod_sla_settings_validation_audit_log_and_thread_sla_breached() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Northwind Primary", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Sister Guild", None, true)
        .await
        .unwrap();
    db::settings::upsert_guild_settings(
        &pool,
        GUILD_A,
        &UpdateGuildSettings {
            mod_log_channel_id: Some(CH_MOD_LOG),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let state = AppState::new(
        pool.clone(),
        test_app_config(&[GUILD_A, GUILD_B]),
        Vec::new(),
        CancellationToken::new(),
    );
    let mock = spawn_mock_discord().await;
    mock.attach_to(&state).await;

    let app = build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sla-sess-admin", ADMIN_UID, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sla-sess-mod", MOD_UID, false, true, false).await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &db::sessions::hash_session_token("sla-sess-admin"),
        GUILD_A,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();
    db::sessions::upsert_session_guild_access(
        &pool,
        &db::sessions::hash_session_token("sla-sess-mod"),
        GUILD_A,
        false,
        true,
        false,
        true,
    )
    .await
    .unwrap();

    // Validation bounds: sla_minutes < 5 and > 10080 rejected with 400.
    for bad_mins in [0, 4, 10_081] {
        let (st, _) = send_json(
            &app,
            "PUT",
            "/api/ask-mod/settings",
            &admin_cookie,
            Some(json!({
                "enabled": true,
                "parent_channel_id": CH_PARENT.to_string(),
                "ping_role_ids": [ROLE_SLA_PING.to_string()],
                "max_open_per_user": 2,
                "cooldown_minutes": 5,
                "auto_archive_minutes": 4320,
                "dm_on_close": true,
                "sla_reminder_enabled": true,
                "sla_minutes": bad_mins
            })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "sla_minutes={bad_mins} must fail"
        );
    }

    // Foreign channel rejected with 400.
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_PARENT.to_string(),
            "ping_role_ids": [ROLE_SLA_PING.to_string()],
            "max_open_per_user": 2,
            "cooldown_minutes": 5,
            "auto_archive_minutes": 4320,
            "dm_on_close": true,
            "sla_reminder_enabled": true,
            "sla_minutes": 60,
            "sla_alert_channel_id": CH_FOREIGN.to_string()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // `@everyone` role rejected with 400.
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_PARENT.to_string(),
            "ping_role_ids": [ROLE_SLA_PING.to_string()],
            "max_open_per_user": 2,
            "cooldown_minutes": 5,
            "auto_archive_minutes": 4320,
            "dm_on_close": true,
            "sla_reminder_enabled": true,
            "sla_minutes": 60,
            "sla_alert_role_id": GUILD_A.to_string()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Foreign role rejected with 400.
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_PARENT.to_string(),
            "ping_role_ids": [ROLE_SLA_PING.to_string()],
            "max_open_per_user": 2,
            "cooldown_minutes": 5,
            "auto_archive_minutes": 4320,
            "dm_on_close": true,
            "sla_reminder_enabled": true,
            "sla_minutes": 60,
            "sla_alert_role_id": ROLE_FOREIGN.to_string()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Valid SLA settings save succeeds, exposes all 4 SLA fields + fallback, and writes audit log.
    let (st, saved) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_PARENT.to_string(),
            "ping_role_ids": [ROLE_SLA_PING.to_string()],
            "max_open_per_user": 5,
            "cooldown_minutes": 0,
            "auto_archive_minutes": 4320,
            "dm_on_close": true,
            "sla_reminder_enabled": true,
            "sla_minutes": 45,
            "sla_alert_channel_id": CH_SLA_ALERT.to_string(),
            "sla_alert_role_id": ROLE_SLA_PING.to_string()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved["sla_reminder_enabled"], true);
    assert_eq!(saved["sla_minutes"], 45);
    assert_eq!(saved["sla_alert_channel_id"], CH_SLA_ALERT.to_string());
    assert_eq!(saved["sla_alert_role_id"], ROLE_SLA_PING.to_string());
    assert_eq!(saved["fallback_mod_log_channel_id"], CH_MOD_LOG.to_string());

    // Audit log captured the SLA fields.
    let (audit_rows, _, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            action: Some("moderation.ask_mod_settings_updated"),
            limit: 5,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(audit_rows.len(), 1);
    let audit_details: Value = serde_json::from_str(&audit_rows[0].details_json).unwrap();
    assert_eq!(audit_details["sla_minutes"], 45);
    assert_eq!(audit_details["sla_reminder_enabled"], true);
    assert_eq!(
        audit_details["sla_alert_channel_id"],
        CH_SLA_ALERT.to_string()
    );
    assert_eq!(
        audit_details["sla_alert_role_id"],
        ROLE_SLA_PING.to_string()
    );

    // Omitting SLA keys on a subsequent PUT preserves existing SLA configuration.
    let (st, preserved) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_PARENT.to_string(),
            "ping_role_ids": [ROLE_SLA_PING.to_string()],
            "max_open_per_user": 5,
            "cooldown_minutes": 0,
            "auto_archive_minutes": 4320,
            "dm_on_close": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(preserved["sla_reminder_enabled"], true);
    assert_eq!(preserved["sla_minutes"], 45);
    assert_eq!(preserved["sla_alert_channel_id"], CH_SLA_ALERT.to_string());

    // Create 1 overdue unclaimed, 1 fresh unclaimed, and 1 overdue claimed thread.
    let overdue = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "question",
            subject: "API overdue unclaimed thread",
            initial_message: "Needs attention past 45m SLA.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_500_001,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, overdue.id, 90).await;

    let fresh = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "question",
            subject: "API fresh unclaimed thread",
            initial_message: "Opened 5 minutes ago.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_500_002,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, fresh.id, 5).await;

    let claimed = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: AUTHOR_UID,
            author_name: "Alex",
            topic: "question",
            subject: "API overdue claimed thread",
            initial_message: "Claimed by staff.",
            parent_channel_id: CH_PARENT,
            thread_id: 9_500_003,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    backdate_thread(&pool, claimed.id, 120).await;
    ask_mod::claim_inquiry(&pool, GUILD_A, claimed.id, Some(MOD_UID), None)
        .await
        .unwrap();

    // Claim SLA reminder on `overdue` so `sla_reminded_at` is populated too.
    let reminded_ts = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    assert!(
        ask_mod::claim_sla_reminder(&pool, GUILD_A, overdue.id, &reminded_ts)
            .await
            .unwrap()
    );

    assert!(
        ask_mod::finish_sla_reminder(&pool, GUILD_A, overdue.id, &reminded_ts, true)
            .await
            .unwrap()
    );
    let reminded_ts = ask_mod::get_inquiry(&pool, GUILD_A, overdue.id)
        .await
        .unwrap()
        .unwrap()
        .sla_reminded_at
        .unwrap();

    // Moderator inspects list & detail endpoints.
    let (st, list_res) = send_json(
        &app,
        "GET",
        "/api/ask-mod/inquiries?status=active",
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let items = list_res["inquiries"].as_array().unwrap();
    assert_eq!(items.len(), 3);

    let find_item = |id: i64| items.iter().find(|i| i["id"].as_i64() == Some(id)).unwrap();
    assert_eq!(find_item(overdue.id)["sla_breached"], true);
    assert_eq!(find_item(overdue.id)["sla_reminded_at"], reminded_ts);
    assert_eq!(find_item(fresh.id)["sla_breached"], false);
    assert!(find_item(fresh.id)["sla_reminded_at"].is_null());
    assert_eq!(find_item(claimed.id)["sla_breached"], false);

    let (st, detail_res) = send_json(
        &app,
        "GET",
        &format!("/api/ask-mod/inquiries/{}", overdue.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail_res["inquiry"]["sla_breached"], true);
    assert_eq!(detail_res["inquiry"]["sla_reminded_at"], reminded_ts);

    // Explicit null clears optional channel & role, and disabling SLA makes `sla_breached == false`.
    let (st, cleared) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_PARENT.to_string(),
            "ping_role_ids": [ROLE_SLA_PING.to_string()],
            "max_open_per_user": 5,
            "cooldown_minutes": 0,
            "auto_archive_minutes": 4320,
            "dm_on_close": true,
            "sla_reminder_enabled": false,
            "sla_minutes": 45,
            "sla_alert_channel_id": null,
            "sla_alert_role_id": null
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cleared["sla_reminder_enabled"], false);
    assert!(cleared["sla_alert_channel_id"].is_null());
    assert!(cleared["sla_alert_role_id"].is_null());

    let (st, detail_disabled) = send_json(
        &app,
        "GET",
        &format!("/api/ask-mod/inquiries/{}", overdue.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail_disabled["inquiry"]["sla_breached"], false);
}

#[test]
fn sla_card_builder_and_allowed_mentions_enforce_non_color_glyph_and_role_scope() {
    let sample = ask_mod::AskModThreadRow {
        id: 42,
        guild_id: GUILD_A as i64,
        author_id: AUTHOR_UID as i64,
        topic: "concern".into(),
        subject: "Private safety question".into(),
        initial_message: "Looking to chat privately with a moderator.".into(),
        status: "open".into(),
        parent_channel_id: CH_PARENT as i64,
        thread_id: 9_600_042,
        starter_message_id: None,
        staff_alert_channel_id: None,
        staff_alert_message_id: None,
        claimed_by: None,
        claimed_at: None,
        closed_by: None,
        closed_at: None,
        close_summary: None,
        internal_note: None,
        message_count: 1,
        last_message_at: "2026-12-09T10:00:00Z".into(),
        last_message_by: Some(AUTHOR_UID as i64),
        last_staff_reply_at: None,
        sla_reminded_at: None,
        sla_delivery_status: "pending".into(),
        created_at: "2026-12-09T10:00:00Z".into(),
        updated_at: "2026-12-09T10:00:00Z".into(),
    };

    let role = serenity::model::id::RoleId::new(ROLE_SLA_PING);
    let card = build_sla_reminder_card(&sample, GUILD_A, 95, 60, Some(role));
    let card_json = serde_json::to_value(&card).unwrap();
    let card_text = card_json.to_string();
    assert!(card_text.contains("⏰"));
    assert!(card_text.contains("Unclaimed (Open)"));
    assert!(card_text.contains("1h 35m"));
    let alert = wlm_discord_bot::bot::ask_mod::cards::build_staff_alert_card(
        &sample,
        "https://discord.com/channels/1/2",
    );
    let staff_text = serde_json::to_string(&alert).unwrap();
    for channel_message in [&card_text, &staff_text] {
        for private_field in [
            &sample.subject,
            &sample.initial_message,
            &sample.topic,
            &sample.author_id.to_string(),
        ] {
            assert!(
                !channel_message.contains(private_field),
                "private data in alert: {private_field}"
            );
        }
    }
    assert!(card_text.contains(&format!("<@&{ROLE_SLA_PING}>")));
    assert!(!card_text.contains('—') && !card_text.contains('–'));

    let allowed_with_role = serde_json::to_value(build_sla_allowed_mentions(Some(role))).unwrap();
    assert_eq!(
        allowed_with_role["roles"],
        json!([ROLE_SLA_PING.to_string()])
    );
    assert!(
        allowed_with_role.get("users").is_none() || allowed_with_role["users"] == json!([]),
        "users must be empty/omitted; got {allowed_with_role}"
    );
    assert!(
        allowed_with_role.get("parse").is_none() || allowed_with_role["parse"] == json!([]),
        "parse must be empty/omitted; got {allowed_with_role}"
    );

    let allowed_none = serde_json::to_value(build_sla_allowed_mentions(None)).unwrap();
    assert!(
        allowed_none.get("roles").is_none() || allowed_none["roles"] == json!([]),
        "roles must be empty/omitted when alert_role_id is None; got {allowed_none}"
    );
    assert!(
        allowed_none.get("users").is_none() || allowed_none["users"] == json!([]),
        "users must be empty/omitted; got {allowed_none}"
    );
    assert!(
        allowed_none.get("parse").is_none() || allowed_none["parse"] == json!([]),
        "parse must be empty/omitted; got {allowed_none}"
    );
}
