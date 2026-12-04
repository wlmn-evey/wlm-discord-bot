mod common;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::test_pool;
use wlm_discord_bot::api;
use wlm_discord_bot::config::{AppConfig, IpNetwork};
use wlm_discord_bot::db;
use wlm_discord_bot::state::{AppState, MAX_GUILD_CONFIG_CACHE_ENTRIES};

const ENV_PRIMARY_GUILD_ID: u64 = 777_000_000_000_000_001;
const DB_KNOWN_GUILD_ID: u64 = 777_000_000_000_000_002;
const UNKNOWN_GUILD_ID: u64 = 777_000_000_000_999_999;
const MEMBER_UID: u64 = 777_000_000_000_111_111;
const ADMIN_UID: u64 = 777_000_000_000_222_222;

async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("invalid JSON ({e}): {}", String::from_utf8_lossy(&bytes)))
}

#[tokio::test]
async fn bootstrap_primary_guild_from_env_migrates_sentinel_rows_cleanly() {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), ENV_PRIMARY_GUILD_ID.to_string());
    env.insert("SUPPORTER_ROLE_ID".into(), "777000000000333333".into());
    env.insert(
        "GIVEBUTTER_DONATION_URL".into(),
        "https://givebutter.com/wave1test".into(),
    );
    let config = AppConfig::from_map(&env);

    // Seed sentinel guild_id = 0 / 'guild:0' / NULL rows across all tables touched by bootstrap.
    sqlx::query(
        "INSERT INTO scheduled_job_runs (guild_id, job_name, last_run_at)
         VALUES (0, 'sam_daily', '2026-12-01T00:00:00Z'),
                (0, 'donation_reconciliation', '2026-12-01T01:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO dsr_compliance_archive (
             original_dsr_id, user_id_hash, request_type, final_status,
             identity_verified, requested_at, guild_id
         ) VALUES (99, 'wave1-hash-abc', 'access', 'completed', TRUE, '2026-12-01T00:00:00Z', NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query("INSERT INTO activity (guild_id, user_id, message_count) VALUES (0, $1, 42)")
        .bind(MEMBER_UID as i64)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO graduation_queue (guild_id, user_id, requested_by) VALUES (0, $1, $2)",
    )
    .bind(MEMBER_UID as i64)
    .bind(ADMIN_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO tomato_stats (scope_key, user_id, coins, splatted_until)
         VALUES ('guild:0', $1, 315, '2026-12-10T00:00:00Z')",
    )
    .bind(MEMBER_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO tomato_inventory (scope_key, user_id, item_name, quantity)
         VALUES ('guild:0', $1, 'Fresh Basil', 3)",
    )
    .bind(MEMBER_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO processing_restrictions (scope_key, user_id, restriction_type)
         VALUES ('guild:0', $1, 'xp_tracking')",
    )
    .bind(MEMBER_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO privacy_consents (scope_key, user_id, consent_type)
         VALUES ('guild:0', $1, 'profile_data')",
    )
    .bind(MEMBER_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Execute bootstrap (must succeed without rolling back on missing scheduled_job_runs columns).
    db::guilds::bootstrap_primary_guild_from_env(&pool, &config)
        .await
        .expect("bootstrap_primary_guild_from_env must succeed cleanly against migrated Postgres");

    // Re-running must be strictly idempotent.
    db::guilds::bootstrap_primary_guild_from_env(&pool, &config)
        .await
        .expect("second bootstrap_primary_guild_from_env call must be idempotent");

    let primary_row = db::guilds::get_guild(&pool, ENV_PRIMARY_GUILD_ID)
        .await
        .unwrap()
        .expect("primary guild row must be seeded");
    assert!(primary_row.is_primary);
    assert!(primary_row.is_active);

    let migrated_sam: Option<String> = sqlx::query_scalar(
        "SELECT last_run_at FROM scheduled_job_runs WHERE guild_id = $1 AND job_name = 'sam_daily'",
    )
    .bind(ENV_PRIMARY_GUILD_ID as i64)
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(migrated_sam.as_deref(), Some("2026-12-01T00:00:00Z"));

    let sentinel_sam_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scheduled_job_runs WHERE guild_id = 0 AND job_name = 'sam_daily'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sentinel_sam_left, 0);

    let global_recon: Option<String> = sqlx::query_scalar(
        "SELECT last_run_at FROM scheduled_job_runs WHERE guild_id = 0 AND job_name = 'donation_reconciliation'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(global_recon.as_deref(), Some("2026-12-01T01:00:00Z"));

    let archive_gid: Option<i64> = sqlx::query_scalar(
        "SELECT guild_id FROM dsr_compliance_archive WHERE original_dsr_id = 99",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(archive_gid, Some(ENV_PRIMARY_GUILD_ID as i64));

    let msg_count: i64 = sqlx::query_scalar(
        "SELECT message_count FROM activity WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(ENV_PRIMARY_GUILD_ID as i64)
    .bind(MEMBER_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(msg_count, 42);

    let target_scope = format!("guild:{ENV_PRIMARY_GUILD_ID}");
    let coins: i64 =
        sqlx::query_scalar("SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
            .bind(&target_scope)
            .bind(MEMBER_UID as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(coins, 315);

    let splat: Option<String> = sqlx::query_scalar(
        "SELECT splatted_until FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(ENV_PRIMARY_GUILD_ID as i64)
    .bind(MEMBER_UID as i64)
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(splat.as_deref(), Some("2026-12-10T00:00:00Z"));
}

#[tokio::test]
async fn allowed_guild_ids_invalid_tokens_or_empty_parse_fail_closed() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, ENV_PRIMARY_GUILD_ID, "Primary Guild", None, true)
        .await
        .unwrap();

    for raw in [
        "not-a-snowflake",
        "1234567890",
        "0",
        ",,,",
        &format!("{ENV_PRIMARY_GUILD_ID},bad-guild"),
    ] {
        let mut env = HashMap::new();
        env.insert("DISCORD_BOT_TOKEN".into(), "valid-bot-token".into());
        env.insert("PRIMARY_GUILD_ID".into(), ENV_PRIMARY_GUILD_ID.to_string());
        env.insert("ALLOWED_GUILD_IDS".into(), raw.to_string());

        let config = AppConfig::from_map(&env);
        let errors = config.validate();
        assert!(
            errors.iter().any(|e| e.starts_with("ALLOWED_GUILD_IDS")),
            "validate() must report ALLOWED_GUILD_IDS error for {raw:?}, got {errors:?}"
        );
        assert!(!config.is_guild_allowed(ENV_PRIMARY_GUILD_ID));
        assert!(!config.is_guild_allowed(DB_KNOWN_GUILD_ID));

        let state = AppState::new(pool.clone(), config, errors, CancellationToken::new());
        assert!(
            state.primary_guild_id().await.is_none(),
            "primary_guild_id() must fail closed when ALLOWED_GUILD_IDS={raw:?} is invalid"
        );

        let router = api::build_router(state);
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/public/leaderboard/meta?guild_id={ENV_PRIMARY_GUILD_ID}"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "HTTP route must fail closed (403) when ALLOWED_GUILD_IDS={raw:?}"
        );
        assert_eq!(json_body(resp).await["code"], "guild_not_allowed");
    }
}

#[tokio::test]
async fn ipv4_mapped_ipv6_trusted_proxy_matches_cidr_and_enforces_rate_limits() {
    let net = IpNetwork::parse("10.0.0.0/8").unwrap();
    assert!(net.contains("::ffff:10.12.34.56".parse::<IpAddr>().unwrap()));
    assert!(!net.contains("::ffff:192.168.1.1".parse::<IpAddr>().unwrap()));
    assert!(!net.contains("::1".parse::<IpAddr>().unwrap()));

    let mapped_net = IpNetwork::parse("::ffff:10.0.0.0/104").unwrap();
    assert!(mapped_net.contains("10.12.34.56".parse::<IpAddr>().unwrap()));
    assert!(mapped_net.contains("::ffff:10.12.34.56".parse::<IpAddr>().unwrap()));
    assert!(!mapped_net.contains("192.168.1.1".parse::<IpAddr>().unwrap()));

    // End-to-end verification: dual-stack [::] socket delivers peer IP as `::ffff:10.0.0.5`
    // while `TRUSTED_PROXY_IPS` is configured with IPv4 `10.0.0.0/8`.
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), ENV_PRIMARY_GUILD_ID.to_string());
    env.insert("TRUSTED_PROXY_IPS".into(), "10.0.0.0/8,127.0.0.1".into());
    let config = AppConfig::from_map(&env);
    assert!(config.is_trusted_proxy("::ffff:10.0.0.5".parse().unwrap()));
    assert!(config.is_trusted_proxy("::ffff:127.0.0.1".parse().unwrap()));
    assert!(!config.is_trusted_proxy("::ffff:198.51.100.9".parse().unwrap()));

    let state = AppState::new(pool, config, vec![], CancellationToken::new());
    let router = api::build_router(state);

    let trusted_dual_stack_peer: SocketAddr = "[::ffff:10.0.0.5]:54321".parse().unwrap();
    // 4 requests from 4 distinct forwarded client IPs behind a trusted dual-stack proxy MUST all succeed (201).
    for i in 0..4u64 {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/public/privacy/request")
            .header("x-requested-with", "fetch")
            .header("x-forwarded-for", format!("203.0.113.{}", i + 10))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({
                    "discord_user_id": (MEMBER_UID + i).to_string(),
                    "request_type": "access"
                })
                .to_string(),
            ))
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(trusted_dual_stack_peer));
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::CREATED,
            "trusted dual-stack proxy peer must honor X-Forwarded-For client bucket #{i}"
        );
    }

    // Conversely, an untrusted dual-stack peer (`::ffff:198.51.100.9`) must NOT bypass rate limiting via XFF.
    let untrusted_dual_stack_peer: SocketAddr = "[::ffff:198.51.100.9]:54321".parse().unwrap();
    for i in 0..4u64 {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/public/privacy/request")
            .header("x-requested-with", "fetch")
            .header("x-forwarded-for", format!("198.51.100.{}", i + 50))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({
                    "discord_user_id": (MEMBER_UID + 100 + i).to_string(),
                    "request_type": "access"
                })
                .to_string(),
            ))
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(untrusted_dual_stack_peer));
        let resp = router.clone().oneshot(req).await.unwrap();
        if i < 3 {
            assert_eq!(resp.status(), StatusCode::CREATED);
        } else {
            assert_eq!(
                resp.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "untrusted dual-stack peer must be rate-limited on direct socket IP"
            );
        }
    }
}

#[tokio::test]
async fn guild_config_cache_is_bounded_and_never_caches_unknown_guilds() {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), ENV_PRIMARY_GUILD_ID.to_string());
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    // 1. Probing 100 random nonexistent guilds must add ZERO entries to guild_config_cache.
    for offset in 0..100u64 {
        let unknown_gid = 888_000_000_000_000_000 + offset;
        let gcfg = state.guild_config(unknown_gid).await;
        assert_eq!(gcfg.guild_id, unknown_gid);
    }
    assert_eq!(
        state.guild_config_cache.len(),
        0,
        "unknown guilds must never be inserted into guild_config_cache"
    );

    // 2. Env primary guild IS cached.
    let _ = state.guild_config(ENV_PRIMARY_GUILD_ID).await;
    assert_eq!(state.guild_config_cache.len(), 1);

    // 3. Seeding more real DB guilds than MAX_GUILD_CONFIG_CACHE_ENTRIES stays strictly bounded.
    let total_real_guilds = (MAX_GUILD_CONFIG_CACHE_ENTRIES + 40) as i64;
    let base_gid = 900_000_000_000_000_000i64;
    sqlx::query(
        "INSERT INTO guilds (guild_id, name, is_active, is_primary)
         SELECT $1 + gs, 'Guild ' || gs::text, TRUE, FALSE
         FROM generate_series(1, $2) AS gs",
    )
    .bind(base_gid)
    .bind(total_real_guilds)
    .execute(&pool)
    .await
    .unwrap();

    for offset in 1..=(total_real_guilds as u64) {
        let gid = (base_gid as u64) + offset;
        let _ = state.guild_config(gid).await;
        assert!(
            state.guild_config_cache.len() <= MAX_GUILD_CONFIG_CACHE_ENTRIES,
            "guild_config_cache exceeded cap ({} > {}) at offset {offset}",
            state.guild_config_cache.len(),
            MAX_GUILD_CONFIG_CACHE_ENTRIES
        );
    }
    assert!(!state.guild_config_cache.is_empty());
}

#[tokio::test]
async fn public_endpoints_reject_unknown_guilds_with_404_without_cache_or_dsr_flooding() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, DB_KNOWN_GUILD_ID, "Registered Guild", None, true)
        .await
        .unwrap();

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), ENV_PRIMARY_GUILD_ID.to_string());
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let router = api::build_router(state.clone());

    // 1. Unknown random guild snowflakes return 404 guild_not_found across query, header, and path vectors.
    let unknown_get_requests = vec![
        Request::builder()
            .uri(format!(
                "/api/public/leaderboard/meta?guild_id={UNKNOWN_GUILD_ID}"
            ))
            .body(Body::empty())
            .unwrap(),
        Request::builder()
            .uri("/api/public/leaderboard/meta")
            .header("X-WLM-Guild-Id", UNKNOWN_GUILD_ID.to_string())
            .body(Body::empty())
            .unwrap(),
        Request::builder()
            .uri(format!(
                "/api/guilds/{UNKNOWN_GUILD_ID}/public/leaderboard/meta"
            ))
            .body(Body::empty())
            .unwrap(),
        Request::builder()
            .uri(format!(
                "/api/public/leaderboard/xp?guild_id={UNKNOWN_GUILD_ID}"
            ))
            .body(Body::empty())
            .unwrap(),
        Request::builder()
            .uri(format!(
                "/api/public/leaderboard/tomato?guild_id={UNKNOWN_GUILD_ID}"
            ))
            .body(Body::empty())
            .unwrap(),
        Request::builder()
            .uri(format!(
                "/api/public/privacy/request?guild_id={UNKNOWN_GUILD_ID}"
            ))
            .body(Body::empty())
            .unwrap(),
        Request::builder()
            .uri(format!("/api/public/qa/meta?guild_id={UNKNOWN_GUILD_ID}"))
            .body(Body::empty())
            .unwrap(),
    ];

    for req in unknown_get_requests {
        let uri = req.uri().to_string();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "expected 404 for unknown guild on {uri}"
        );
        assert_eq!(json_body(resp).await["code"], "guild_not_found");
    }

    // POST /api/public/privacy/request with unknown guild returns 404 and inserts ZERO DSR rows.
    for req in [
        Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/public/privacy/request?guild_id={UNKNOWN_GUILD_ID}"
            ))
            .header("x-requested-with", "fetch")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({
                    "discord_user_id": MEMBER_UID.to_string(),
                    "request_type": "access"
                })
                .to_string(),
            ))
            .unwrap(),
        Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/guilds/{UNKNOWN_GUILD_ID}/public/privacy/request"
            ))
            .header("x-requested-with", "fetch")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({
                    "discord_user_id": MEMBER_UID.to_string(),
                    "request_type": "access"
                })
                .to_string(),
            ))
            .unwrap(),
    ] {
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert_eq!(json_body(resp).await["code"], "guild_not_found");
    }

    // Zero cache pollution and zero DSR rows for UNKNOWN_GUILD_ID.
    assert!(!state.guild_config_cache.contains_key(&UNKNOWN_GUILD_ID));
    let unknown_dsrs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM data_subject_requests WHERE guild_id = $1")
            .bind(UNKNOWN_GUILD_ID as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unknown_dsrs, 0);

    // 2. Both env primary guild (no DB row required) and DB-registered guild remain accepted.
    for known_gid in [ENV_PRIMARY_GUILD_ID, DB_KNOWN_GUILD_ID] {
        let meta = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/public/leaderboard/meta?guild_id={known_gid}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            meta.status(),
            StatusCode::OK,
            "known guild {known_gid} must return 200 on leaderboard meta"
        );

        let dsr = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/api/public/privacy/request?guild_id={known_gid}"))
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "discord_user_id": (MEMBER_UID + known_gid % 10).to_string(),
                            "request_type": "access"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            dsr.status(),
            StatusCode::CREATED,
            "known guild {known_gid} must accept public DSR submission"
        );
    }

    // 3. Unconfigured instance (no GUILD_ID, empty guilds table): RequiredGuild returns 400 guild_required,
    //    while static GET /api/public/privacy/request without guild_id stays 200 OK.
    let empty_pool = test_pool().await;
    let empty_state = AppState::new(
        empty_pool,
        AppConfig::from_map(&HashMap::new()),
        vec![],
        CancellationToken::new(),
    );
    let empty_router = api::build_router(empty_state);

    let schema_resp = empty_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/privacy/request")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(schema_resp.status(), StatusCode::OK);

    let no_guild_meta = empty_router
        .oneshot(
            Request::builder()
                .uri("/api/public/leaderboard/meta")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_guild_meta.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_body(no_guild_meta).await["code"], "guild_required");
}
