mod common;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Datelike, Utc};
use futures_util::future::join_all;
use http_body_util::BodyExt;
use poise::serenity_prelude as serenity;
use serde_json::Value;
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::{ChannelType, GuildChannel, Message};
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{ChannelId, GuildId, MessageId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use sqlx::postgres::PgPoolOptions;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{AbortOnDrop, TempPathGuard, create_signed_member_session_cookie, test_pool};
use wlm_discord_bot::api;
use wlm_discord_bot::bot::announcements::{
    run_birthday_announcements_sweep, run_scheduled_messages_sweep,
};
use wlm_discord_bot::config::{
    AppConfig, DEFAULT_DB_MAX_CONNECTIONS, MAX_DB_MAX_CONNECTIONS, MIN_DB_MAX_CONNECTIONS,
};
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::{AuditCategory, AuditEntry, AuditTargetType};
use wlm_discord_bot::db::announcements::{ScheduledMessageInput, UpdateProfileBirthdaySettings};
use wlm_discord_bot::db::networks::guild_scope_key;
use wlm_discord_bot::db::profiles::UpsertMemberProfileInput;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_A: u64 = 1_382_491_029_384_757_001;
const GUILD_B: u64 = 1_382_491_029_384_757_002;
const BOT_UID: u64 = 1_400_000_000_000_001_001;
const OWNER_UID: u64 = 1_400_000_000_000_001_002;
const USER_1: u64 = 1_400_000_000_000_001_101;
const USER_2: u64 = 1_400_000_000_000_001_102;
const USER_3: u64 = 1_400_000_000_000_001_103;
const USER_4: u64 = 1_400_000_000_000_001_104;
const CH_ANNOUNCE: u64 = 1_600_000_000_000_001_001;

fn build_state(pool: sqlx::PgPool, guild_id: u64) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-a-perf-test-secret-with-more-than-32-characters-0123456789".into(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

fn test_db_url_for_name(db_name: &str) -> String {
    let base = std::env::var("TEST_DATABASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("DATABASE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "postgres://wlm:wlm@127.0.0.1:5432/postgres".to_string());
    let mut parsed = url::Url::parse(&base).expect("valid test postgres url");
    parsed.set_path(&format!("/{db_name}"));
    parsed.to_string()
}

fn make_member(guild_id: u64, user_id: u64, username: &str, is_bot: bool) -> Member {
    let mut user = User::default();
    user.id = UserId::new(user_id);
    user.name = username.parse().unwrap();
    let mut user_val = serde_json::to_value(&user).unwrap();
    user_val["bot"] = serde_json::json!(is_bot);
    let user: User = serde_json::from_value(user_val).unwrap();

    let mut member = Member::default();
    member.guild_id = GuildId::new(guild_id);
    member.user = user;
    member
}

fn make_channel(guild_id: u64, channel_id: u64, name: &str) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(channel_id);
    ch.base.guild_id = GuildId::new(guild_id);
    ch.base.kind = ChannelType::Text;
    ch.base.name = name.parse().unwrap();
    ch
}

fn make_mock_discord_message_json(channel_id: u64, message_id: u64) -> String {
    let mut msg = Message::default();
    msg.id = MessageId::new(message_id);
    msg.channel_id = ChannelId::new(channel_id).widen();
    serde_json::to_string(&msg).unwrap()
}

struct MockDiscordServerState {
    hits: AtomicUsize,
    advisory_lock_seen_during_http: AtomicBool,
    pool_checkout_blocked_during_http: AtomicBool,
    fail_http: AtomicBool,
}

async fn attach_observing_mock_discord_handle(
    state: &AppState,
    guild_id: u64,
    member_ids: &[u64],
    sweep_pool: sqlx::PgPool,
    observer_pool: sqlx::PgPool,
) -> (Arc<MockDiscordServerState>, AbortOnDrop) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stats = Arc::new(MockDiscordServerState {
        hits: AtomicUsize::new(0),
        advisory_lock_seen_during_http: AtomicBool::new(false),
        pool_checkout_blocked_during_http: AtomicBool::new(false),
        fail_http: AtomicBool::new(false),
    });
    let stats_bg = stats.clone();

    let server_task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let hit_idx = stats_bg.hits.fetch_add(1, Ordering::SeqCst) + 1;
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;

            // While Discord HTTP I/O is actively in flight:
            // 1. Verify ZERO advisory locks exist in pg_locks for this database.
            let advisory_locks: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::bigint
                 FROM pg_locks
                 WHERE locktype = 'advisory'
                   AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
            )
            .fetch_one(&observer_pool)
            .await
            .unwrap_or(-1);
            if advisory_locks != 0 {
                stats_bg
                    .advisory_lock_seen_during_http
                    .store(true, Ordering::SeqCst);
            }

            // 2. Verify the 1-connection sweep_pool is completely free (no PoolConnection pinned!).
            match tokio::time::timeout(Duration::from_millis(400), sweep_pool.acquire()).await {
                Ok(Ok(conn)) => {
                    drop(conn);
                }
                _ => {
                    stats_bg
                        .pool_checkout_blocked_during_http
                        .store(true, Ordering::SeqCst);
                }
            }

            let response = if stats_bg.fail_http.load(Ordering::SeqCst) {
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_string()
            } else {
                let body = make_mock_discord_message_json(
                    CH_ANNOUNCE,
                    9_000_000_000_000_000_000 + hit_idx as u64,
                );
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            };
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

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

    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(serde_json::json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-perf-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    let mut guild = Guild::default();
    guild.id = GuildId::new(guild_id);
    guild.name = "Perf Wave A Guild".parse().unwrap();
    guild.owner_id = UserId::new(OWNER_UID);

    let mut everyone = Role::default();
    everyone.id = RoleId::new(guild_id);
    everyone.guild_id = GuildId::new(guild_id);
    everyone.name = "@everyone".parse().unwrap();
    everyone.permissions = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
    guild.roles.insert(everyone);

    guild
        .members
        .insert(make_member(guild_id, BOT_UID, "wlm-perf-bot", true));
    for (idx, &uid) in member_ids.iter().enumerate() {
        guild
            .members
            .insert(make_member(guild_id, uid, &format!("member-{idx}"), false));
    }

    let channels_vec = vec![make_channel(guild_id, CH_ANNOUNCE, "announcements")];
    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(&channels_vec).unwrap();
    guild_val["member_count"] = serde_json::json!(guild.members.len());
    guild_val["guild_scheduled_events"] = serde_json::json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    state
        .mark_bot_ready(
            "wlm-perf-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;

    (stats, AbortOnDrop(server_task))
}

#[tokio::test]
async fn perf_01_streaming_backup_multi_table_fidelity_special_chars_and_permissions() {
    let pool = test_pool().await;

    // Seed multi-row data across several tables, including quotes, backslashes, newlines,
    // Unicode/emoji, NULLs, and nested JSONB details.
    db::guilds::upsert_guild(&pool, GUILD_A, "Guild \"Alpha\" \\ Line1", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Guild Beta 🍅", None, false)
        .await
        .unwrap();

    db::levels::set_user_xp(&pool, USER_1, GUILD_A, 1_250)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, USER_2, GUILD_A, 480)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, USER_3, GUILD_B, 75)
        .await
        .unwrap();

    let tricky_note = "Line 1 \"quoted\" \\ backslash\nLine 2 \t tab & emoji 🍅✨";
    db::notes::add_note(&pool, GUILD_A, USER_1, OWNER_UID, "Owner", tricky_note)
        .await
        .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        USER_2,
        OWNER_UID,
        "Owner",
        "Second note for comma separation",
    )
    .await
    .unwrap();

    db::profiles::upsert_profile(
        &pool,
        GUILD_A,
        USER_1,
        &UpsertMemberProfileInput {
            display_name: "Alice \"Meadow\"".to_string(),
            pronouns: Some("she/her".to_string()),
            bio: Some("Line A\nLine B with \\ slash".to_string()),
            location: None,
            timezone: Some("America/New_York".to_string()),
            birthday_month: Some(4),
            birthday_day: Some(15),
            avatar_url: None,
        },
    )
    .await
    .unwrap();

    db::admin_audit::record(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Config,
            "config.perf_test",
            "Streaming backup fidelity check",
        )
        .actor(Some(OWNER_UID), "Owner")
        .target(AuditTargetType::Guild, GUILD_A, "Guild Alpha")
        .details(serde_json::json!({
            "nested": { "items": [1, 2, 3], "quote": "a\"b\\c" }
        })),
    )
    .await;

    // Seed an excluded sensitive session token to confirm it never leaks into the streamed backup.
    let secret_session_id = "perf01-secret-session-token-must-never-appear-in-backup";
    let hashed_secret_session_id = db::sessions::hash_session_token(secret_session_id);
    db::sessions::create_session(
        &pool,
        &NewSession {
            id: secret_session_id,
            public_id: "perf01-public-session-id",
            user_id: OWNER_UID,
            username: "owner",
            display_name: "Owner",
            avatar_url: None,
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
            is_guild_member: true,
            session_scope: "staff",
            user_agent: Some("perf-test"),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        },
    )
    .await
    .unwrap();

    let staging_dir = TempPathGuard(std::env::temp_dir().join(format!(
        "wlm-perf01-backup-dir-{}-{:08x}",
        std::process::id(),
        rand::random::<u32>()
    )));
    std::fs::create_dir_all(staging_dir.path()).unwrap();
    let backup_path = staging_dir.path().join("snapshot.json");

    db::create_online_backup(&pool, &backup_path)
        .await
        .expect("streaming online backup must succeed");

    // Verify 0o600 permissions on Unix and zero leftover staging temp files.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&backup_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "streamed backup file must enforce 0o600 mode");
    }
    let dir_entries: Vec<String> = std::fs::read_dir(staging_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        dir_entries,
        vec!["snapshot.json".to_string()],
        "atomic rename must leave no orphaned staging temp files"
    );

    let raw = std::fs::read_to_string(&backup_path).unwrap();
    assert!(
        !raw.contains(secret_session_id)
            && !raw.contains(&hashed_secret_session_id)
            && !raw.contains("perf01-public-session-id"),
        "sensitive session token/hash/id must never appear in streamed backup"
    );
    assert!(
        !raw.contains("\n  \"tables\":"),
        "streamed backup must write compact JSON rather than pretty-printing in RAM"
    );

    let parsed: Value = serde_json::from_str(&raw).expect("streamed backup must be valid JSON");
    assert_eq!(parsed["format"], "wlm-discord-bot-postgres-backup-v1");
    assert_eq!(parsed["sessions_excluded"], true);
    let exported_at = parsed["exported_at"]
        .as_str()
        .expect("exported_at RFC3339 string");
    chrono::DateTime::parse_from_rfc3339(exported_at).expect("exported_at must be valid RFC3339");

    let tables_obj = parsed["tables"]
        .as_object()
        .expect("backup must contain tables object");
    let exported_keys: BTreeSet<&str> = tables_obj.keys().map(String::as_str).collect();
    let expected_keys: BTreeSet<&str> = db::BACKUP_TABLES.iter().copied().collect();
    assert_eq!(exported_keys, expected_keys);

    for &excluded in db::BACKUP_EXCLUDED_TABLES {
        assert!(
            tables_obj.get(excluded).is_none(),
            "excluded table `{excluded}` must not be present in streamed backup"
        );
    }

    assert_eq!(tables_obj["guilds"].as_array().unwrap().len(), 2);
    assert_eq!(tables_obj["users"].as_array().unwrap().len(), 3);
    assert_eq!(tables_obj["member_notes"].as_array().unwrap().len(), 2);
    assert!(
        tables_obj["member_notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["content"] == tricky_note),
        "special characters, quotes, backslashes, newlines, and emoji must round-trip intact"
    );
    let profile_row = &tables_obj["member_profiles"].as_array().unwrap()[0];
    assert_eq!(profile_row["display_name"], "Alice \"Meadow\"");
    assert_eq!(profile_row["bio"], "Line A\nLine B with \\ slash");
    assert!(profile_row["location"].is_null());

    let audit_rows = tables_obj["admin_audit_logs"].as_array().unwrap();
    assert!(
        audit_rows.iter().any(|r| {
            r["action"] == "config.perf_test" && r["details"]["nested"]["quote"] == "a\"b\\c"
        }),
        "JSONB details column must stream cleanly without double-encoding"
    );
    assert!(
        tables_obj["community_networks"]
            .as_array()
            .unwrap()
            .is_empty(),
        "empty tables must serialize as valid empty JSON arrays"
    );
}

#[tokio::test]
async fn perf_01_pool_config_bounds_validation_and_live_init_pool_for_config() {
    // 1. Default & boundary parsing via AppConfig::from_map
    let default_cfg = AppConfig::from_map(&HashMap::new());
    assert_eq!(default_cfg.db_max_connections, DEFAULT_DB_MAX_CONNECTIONS);
    assert!(default_cfg.invalid_db_max_connections.is_none());

    for valid in [MIN_DB_MAX_CONNECTIONS, 16, 28, MAX_DB_MAX_CONNECTIONS] {
        let mut env = HashMap::new();
        env.insert("DISCORD_BOT_TOKEN".into(), "test-token".into());
        env.insert("DB_MAX_CONNECTIONS".into(), valid.to_string());
        let cfg = AppConfig::from_map(&env);
        assert_eq!(cfg.db_max_connections, valid);
        assert!(cfg.validate().is_empty());
    }

    for invalid in ["0", "3", "41", "50", "-8", "sixteen"] {
        let mut env = HashMap::new();
        env.insert("DISCORD_BOT_TOKEN".into(), "test-token".into());
        env.insert("DB_MAX_CONNECTIONS".into(), invalid.into());
        let cfg = AppConfig::from_map(&env);
        assert_eq!(cfg.db_max_connections, DEFAULT_DB_MAX_CONNECTIONS);
        assert!(
            cfg.validate()
                .iter()
                .any(|err| err.starts_with("DB_MAX_CONNECTIONS")),
            "expected validation error for DB_MAX_CONNECTIONS={invalid}"
        );
    }

    // 2. Hardened PgPoolOptions builder checks
    let opts = db::build_pool_options(20);
    assert_eq!(opts.get_max_connections(), 20);
    assert_eq!(opts.get_min_connections(), 1);
    assert_eq!(opts.get_acquire_timeout(), Duration::from_secs(10));
    assert_eq!(opts.get_idle_timeout(), Some(Duration::from_secs(300)));
    assert_eq!(opts.get_max_lifetime(), Some(Duration::from_secs(1800)));
    assert!(!opts.get_test_before_acquire());

    // 3. End-to-end live pool initialization via init_pool_for_config against isolated test DB
    let base_pool = test_pool().await;
    let db_name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&base_pool)
        .await
        .unwrap();
    let db_url = test_db_url_for_name(&db_name);

    let mut env = HashMap::new();
    env.insert("DATABASE_URL".into(), db_url);
    env.insert("DB_MAX_CONNECTIONS".into(), "6".into());
    let cfg = AppConfig::from_map(&env);
    assert_eq!(cfg.db_max_connections, 6);

    let live_pool = db::init_pool_for_config(&cfg)
        .await
        .expect("init_pool_for_config must connect and verify migrations");
    assert_eq!(live_pool.options().get_max_connections(), 6);
    assert_eq!(
        live_pool.options().get_max_lifetime(),
        Some(Duration::from_secs(1800))
    );
    assert!(!live_pool.options().get_test_before_acquire());
    let (ping,): (i32,) = sqlx::query_as("SELECT 1")
        .fetch_one(&live_pool)
        .await
        .unwrap();
    assert_eq!(ping, 1);
    live_pool.close().await;
}

#[tokio::test]
async fn perf_02_announcement_sweeps_never_hold_advisory_locks_or_pool_conns_across_discord_http() {
    let observer_pool = test_pool().await;
    let connect_opts = (*observer_pool.connect_options()).clone();

    // Use a strict 1-connection pool for the sweep AppState: the old session advisory-lock
    // implementation immediately self-deadlocked with PoolTimedOut on max_connections(1)!
    let single_conn_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with(connect_opts)
        .await
        .expect("connect 1-conn sweep pool");

    let state = build_state(single_conn_pool.clone(), GUILD_A);
    let (mock_stats, _server_guard) = attach_observing_mock_discord_handle(
        &state,
        GUILD_A,
        &[USER_1, USER_2, USER_3],
        single_conn_pool.clone(),
        observer_pool.clone(),
    )
    .await;

    db::guilds::upsert_guild(&observer_pool, GUILD_A, "Perf Wave A Guild", None, true)
        .await
        .unwrap();

    // Enable both scheduled messages and birthday announcements.
    db::announcements::upsert_settings(
        &observer_pool,
        GUILD_A,
        &UpdateProfileBirthdaySettings {
            scheduled_announcements_enabled: true,
            birthday_announcements_enabled: true,
            birthday_channel_id: Some(CH_ANNOUNCE),
            guild_timezone: "UTC".to_string(),
            birthday_announce_hour: 0,
            birthday_message_template: "Happy birthday {mentions}!".to_string(),
        },
    )
    .await
    .unwrap();

    // 1. Seed a due scheduled announcement (backdate scheduled_at so it is immediately due).
    let future_iso = (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
    let created = db::announcements::create_scheduled_message(
        &observer_pool,
        GUILD_A,
        OWNER_UID,
        &ScheduledMessageInput {
            channel_id: CH_ANNOUNCE,
            content: "Scheduled announcement without HTTP-held DB lock!",
            mention_mode: Some("none"),
            scheduled_at_iso: &future_iso,
        },
        Utc::now(),
    )
    .await
    .unwrap();
    let due_iso = (Utc::now() - chrono::Duration::minutes(2))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE scheduled_messages SET scheduled_at = $1 WHERE id = $2")
        .bind(&due_iso)
        .bind(created.id)
        .execute(&observer_pool)
        .await
        .unwrap();

    // Run scheduled sweep on the 1-connection pool.
    let sched_summary = run_scheduled_messages_sweep(&state, GUILD_A).await;
    assert_eq!(sched_summary.checked, 1);
    assert_eq!(sched_summary.posted, 1);
    assert_eq!(sched_summary.failed, 0);
    assert_eq!(mock_stats.hits.load(Ordering::SeqCst), 1);
    assert!(
        !mock_stats
            .advisory_lock_seen_during_http
            .load(Ordering::SeqCst),
        "ZERO advisory locks may be held during scheduled announcement Discord HTTP I/O"
    );
    assert!(
        !mock_stats
            .pool_checkout_blocked_during_http
            .load(Ordering::SeqCst),
        "ZERO PgPool connections may be pinned across scheduled announcement Discord HTTP I/O"
    );

    let updated_row = db::announcements::get_scheduled_message(&observer_pool, GUILD_A, created.id)
        .await
        .unwrap()
        .unwrap();
    assert!(updated_row.posted_at.is_some());

    // 2. Seed today's birthdays: USER_1 and USER_2 eligible; USER_3 opted out via GDPR restriction.
    let today = Utc::now().date_naive();
    let scope_key = guild_scope_key(GUILD_A);
    for (uid, name) in [
        (USER_1, "Birthday One"),
        (USER_2, "Birthday Two"),
        (USER_3, "Opted Out Three"),
    ] {
        db::profiles::upsert_profile(
            &observer_pool,
            GUILD_A,
            uid,
            &UpsertMemberProfileInput {
                display_name: name.to_string(),
                birthday_month: Some(today.month() as i16),
                birthday_day: Some(today.day() as i16),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
    db::privacy::restrictions::add_restriction(
        &observer_pool,
        &scope_key,
        USER_3,
        "birthday_announcements",
        Some("Quiet birthday"),
    )
    .await
    .unwrap();

    // Run birthday sweep on the 1-connection pool.
    let bday_summary = run_birthday_announcements_sweep(&state, GUILD_A, true)
        .await
        .expect("birthday sweep must succeed on 1-connection pool");
    assert_eq!(bday_summary.eligible_count, 2);
    assert_eq!(bday_summary.announced_count, 2);
    assert_eq!(mock_stats.hits.load(Ordering::SeqCst), 2);
    assert!(
        !mock_stats
            .advisory_lock_seen_during_http
            .load(Ordering::SeqCst),
        "ZERO advisory locks may be held during birthday announcement Discord HTTP I/O"
    );
    assert!(
        !mock_stats
            .pool_checkout_blocked_during_http
            .load(Ordering::SeqCst),
        "ZERO PgPool connections may be pinned across birthday announcement Discord HTTP I/O"
    );

    // Re-running birthday sweep is idempotent (already claimed in birthday_announcement_log).
    let bday_repeat = run_birthday_announcements_sweep(&state, GUILD_A, true)
        .await
        .expect("idempotent repeat birthday sweep must succeed");
    assert_eq!(bday_repeat.eligible_count, 0);
    assert_eq!(bday_repeat.announced_count, 0);
    assert_eq!(
        mock_stats.hits.load(Ordering::SeqCst),
        2,
        "idempotent re-run must not send duplicate Discord HTTP requests"
    );

    // 3. Even after a transient Discord HTTP failure & claim release, zero advisory locks leak!
    mock_stats.fail_http.store(true, Ordering::SeqCst);
    let created_fail = db::announcements::create_scheduled_message(
        &observer_pool,
        GUILD_A,
        OWNER_UID,
        &ScheduledMessageInput {
            channel_id: CH_ANNOUNCE,
            content: "Transient 502 test",
            mention_mode: Some("none"),
            scheduled_at_iso: &future_iso,
        },
        Utc::now(),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE scheduled_messages SET scheduled_at = $1 WHERE id = $2")
        .bind(&due_iso)
        .bind(created_fail.id)
        .execute(&observer_pool)
        .await
        .unwrap();

    let fail_summary = run_scheduled_messages_sweep(&state, GUILD_A).await;
    assert_eq!(fail_summary.transient_errors, 1);

    let remaining_locks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint
         FROM pg_locks
         WHERE locktype = 'advisory'
           AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .fetch_one(&observer_pool)
    .await
    .unwrap();
    assert_eq!(
        remaining_locks, 0,
        "zero advisory locks may remain after sweep error"
    );

    single_conn_pool.close().await;
}

#[tokio::test]
async fn perf_03_member_portal_bounds_pool_concurrency_and_preserves_xp_gap_and_qa_parity() {
    let base_pool = test_pool().await;
    let connect_opts = (*base_pool.connect_options()).clone();

    db::guilds::upsert_guild(&base_pool, GUILD_A, "Portal Parity Guild", None, true)
        .await
        .unwrap();

    // Seed 4 users covering every rank/tie/zero-XP edge case:
    // - USER_1 (lowest UID): 1000 XP -> Rank #1, xp_to_next_rank = None
    // - USER_2 (mid UID):     500 XP -> Rank #2, xp_to_next_rank = Some(500)
    // - USER_3 (higher UID):  500 XP -> Rank #3 (tie broken by user_id ASC), xp_to_next_rank = Some(1)
    // - USER_4:               no users row -> Rank None, xp_to_next_rank = None
    db::levels::set_user_xp(&base_pool, USER_1, GUILD_A, 1_000)
        .await
        .unwrap();
    db::levels::set_user_xp(&base_pool, USER_2, GUILD_A, 500)
        .await
        .unwrap();
    db::levels::set_user_xp(&base_pool, USER_3, GUILD_A, 500)
        .await
        .unwrap();

    // Seed Q&A questions (1 approved, 1 pending, 1 rejected) + 2 answers for USER_2
    let (cat_id,): (i64,) = sqlx::query_as(
        "INSERT INTO qa_categories (guild_id, name, slug, created_by) VALUES ($1, 'General', 'general', $2) RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(OWNER_UID as i64)
    .fetch_one(&base_pool)
    .await
    .unwrap();
    let (q1_id,): (i64,) = sqlx::query_as(
        "INSERT INTO qa_questions (guild_id, category_id, author_id, title, body, status, answer_count)
         VALUES ($1, $2, $3, 'Approved Question', 'Body 1', 'approved', 2) RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(cat_id)
    .bind(USER_2 as i64)
    .fetch_one(&base_pool)
    .await
    .unwrap();
    let (q2_id,): (i64,) = sqlx::query_as(
        "INSERT INTO qa_questions (guild_id, category_id, author_id, title, body, status, answer_count)
         VALUES ($1, $2, $3, 'Pending Question', 'Body 2', 'pending', 0) RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(cat_id)
    .bind(USER_2 as i64)
    .fetch_one(&base_pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO qa_questions (guild_id, category_id, author_id, title, body, status, answer_count)
         VALUES ($1, $2, $3, 'Rejected Question', 'Body 3', 'rejected', 0)",
    )
    .bind(GUILD_A as i64)
    .bind(cat_id)
    .bind(USER_2 as i64)
    .execute(&base_pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO qa_answers (question_id, guild_id, author_id, body)
         VALUES ($1, $3, $4, 'Answer 1'), ($2, $3, $4, 'Answer 2')",
    )
    .bind(q1_id)
    .bind(q2_id)
    .bind(GUILD_A as i64)
    .bind(USER_2 as i64)
    .execute(&base_pool)
    .await
    .unwrap();

    // 1. Test against a 4-connection pool with 8 simultaneous /api/member/portal requests!
    let bounded_pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(5))
        .test_before_acquire(false)
        .connect_with(connect_opts.clone())
        .await
        .expect("connect 4-conn portal pool");
    let state = build_state(bounded_pool.clone(), GUILD_A);
    let app = api::build_router(state.clone());

    let mut cookies = HashMap::new();
    for (idx, uid) in [USER_1, USER_2, USER_3, USER_4].iter().enumerate() {
        let c = create_signed_member_session_cookie(
            &state,
            &format!("perf03-portal-sess-{idx}"),
            *uid,
            true,
        )
        .await;
        cookies.insert(*uid, c);
    }

    // Fire 8 concurrent portal requests (2 per user) onto the 4-connection pool.
    let burst_futs = [
        USER_1, USER_2, USER_3, USER_4, USER_1, USER_2, USER_3, USER_4,
    ]
    .into_iter()
    .map(|uid| {
        let app = app.clone();
        let cookie = cookies[&uid].clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/member/portal?guild_id={GUILD_A}"))
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let json: Value = serde_json::from_slice(&bytes).unwrap();
            (uid, status, json)
        }
    });

    let results = join_all(burst_futs).await;
    for (uid, status, body) in &results {
        assert_eq!(
            *status,
            StatusCode::OK,
            "concurrent portal request for uid={uid} must succeed without PoolTimedOut"
        );

        // Verify exact parity with db::levels::get_user_rank and db::levels::get_xp_gap_to_next_rank!
        let expected_rank = db::levels::get_user_rank(&base_pool, *uid, GUILD_A)
            .await
            .unwrap();
        let expected_gap = db::levels::get_xp_gap_to_next_rank(&base_pool, *uid, GUILD_A)
            .await
            .unwrap()
            .map(|(_, gap)| gap);
        assert_eq!(
            body["xp"]["all_time_rank"].as_i64(),
            expected_rank,
            "all_time_rank parity mismatch for uid={uid}"
        );
        assert_eq!(
            body["xp"]["xp_to_next_rank"].as_i64(),
            expected_gap,
            "xp_to_next_rank parity mismatch for uid={uid}"
        );
    }

    // Check explicit expected values for each user's edge case + consolidated Q&A counts.
    let u1_body = &results.iter().find(|(u, _, _)| *u == USER_1).unwrap().2;
    assert_eq!(u1_body["xp"]["all_time_rank"], 1);
    assert!(u1_body["xp"]["xp_to_next_rank"].is_null());

    let u2_body = &results.iter().find(|(u, _, _)| *u == USER_2).unwrap().2;
    assert_eq!(u2_body["xp"]["all_time_rank"], 2);
    assert_eq!(u2_body["xp"]["xp_to_next_rank"], 500);
    assert_eq!(u2_body["qa"]["total_questions"], 3);
    assert_eq!(u2_body["qa"]["approved_questions"], 1);
    assert_eq!(u2_body["qa"]["pending_questions"], 1);
    assert_eq!(u2_body["qa"]["total_answers"], 2);
    assert_eq!(u2_body["xp"]["daily_xp_14d"].as_array().unwrap().len(), 14);

    let u3_body = &results.iter().find(|(u, _, _)| *u == USER_3).unwrap().2;
    assert_eq!(u3_body["xp"]["all_time_rank"], 3);
    assert_eq!(
        u3_body["xp"]["xp_to_next_rank"], 1,
        "tied XP with higher user_id must have xp_to_next_rank == 1"
    );

    let u4_body = &results.iter().find(|(u, _, _)| *u == USER_4).unwrap().2;
    assert_eq!(u4_body["xp"]["total_xp"], 0);
    assert!(u4_body["xp"]["all_time_rank"].is_null());
    assert!(u4_body["xp"]["xp_to_next_rank"].is_null());

    // 2. Verify xp_tracking privacy restriction returns empty daily_xp_14d cleanly.
    let scope_key = guild_scope_key(GUILD_A);
    db::privacy::restrictions::add_restriction(
        &base_pool,
        &scope_key,
        USER_2,
        "xp_tracking",
        Some("Opt out"),
    )
    .await
    .unwrap();
    let opted_out_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={GUILD_A}"))
                .header(header::COOKIE, &cookies[&USER_2])
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(opted_out_resp.status(), StatusCode::OK);
    let opted_out_json: Value = serde_json::from_slice(
        &opted_out_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(opted_out_json["xp"]["xp_opted_out"], true);
    assert!(
        opted_out_json["xp"]["daily_xp_14d"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 3. Verify zero self-deadlock even on a 1-connection pool!
    let tiny_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(3))
        .test_before_acquire(false)
        .connect_with(connect_opts)
        .await
        .expect("connect 1-conn portal pool");
    let tiny_state = build_state(tiny_pool.clone(), GUILD_A);
    let tiny_app = api::build_router(tiny_state);
    let tiny_resp = tiny_app
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={GUILD_A}"))
                .header(header::COOKIE, &cookies[&USER_1])
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tiny_resp.status(), StatusCode::OK);

    bounded_pool.close().await;
    tiny_pool.close().await;
}
