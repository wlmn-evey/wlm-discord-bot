mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::{AuditCategory, AuditEntry, AuditSource, AuditTargetType};
use wlm_discord_bot::db::privacy::{PrivacyScope, PrivacySettingsUpdate};
use wlm_discord_bot::state::AppState;

const GUILD_A: u64 = 910_000_000_000_000_001;
const GUILD_B: u64 = 910_000_000_000_000_002;

const OWNER_UID: u64 = 920_000_000_000_000_001;
const ADMIN_A_UID: u64 = 920_000_000_000_000_002;
const ADMIN_B_UID: u64 = 920_000_000_000_000_003;
const MOD_UID: u64 = 920_000_000_000_000_004;
const WW_UID: u64 = 920_000_000_000_000_005;
const MEMBER_UID: u64 = 920_000_000_000_000_006;
const TARGET_UID: u64 = 920_000_000_000_000_010;

const HASH_SECRET: &str = "audit-test-hmac-secret-at-least-32-bytes-long!!";

fn test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".to_string(), GUILD_A.to_string());
    env.insert(
        "ALLOWED_GUILD_IDS".to_string(),
        format!("{GUILD_A},{GUILD_B}"),
    );
    env.insert("BOT_OWNER_IDS".to_string(), OWNER_UID.to_string());
    env.insert(
        "DASHBOARD_SESSION_SECRET".to_string(),
        "audit-session-secret-0123456789abcdef0123456789abcdef".to_string(),
    );
    env.insert(
        "PRIVACY_ARCHIVE_HASH_SECRET".to_string(),
        HASH_SECRET.to_string(),
    );
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
}

async fn seed_guilds(pool: &sqlx::PgPool) {
    db::guilds::upsert_guild(pool, GUILD_A, "Audit Guild A", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Audit Guild B", None, true)
        .await
        .unwrap();
}

async fn grant_guild_session(
    state: &AppState,
    sid: &str,
    uid: u64,
    guild_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
) -> String {
    let cookie = common::create_signed_session_cookie(
        state,
        sid,
        uid,
        is_admin,
        is_moderator,
        is_welcome_wagon,
    )
    .await;
    let hashed = db::sessions::hash_session_token(sid);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        is_admin,
        is_moderator,
        is_welcome_wagon,
        true,
    )
    .await
    .unwrap();
    cookie
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn body_json(resp: axum::response::Response) -> Value {
    serde_json::from_str(&body_text(resp).await).unwrap()
}

#[tokio::test]
async fn migration_0023_and_immutability_trigger_enforcement() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    assert!(
        db::BACKUP_TABLES.contains(&"admin_audit_logs"),
        "admin_audit_logs must be registered in db::BACKUP_TABLES"
    );

    let xp_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Xp,
            "xp.member_adjusted",
            "Added 500 XP",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, "TargetBob")
        .details(serde_json::json!({
            "member_id": TARGET_UID.to_string(),
            "username": "TargetBob",
            "xp_delta": 500,
        })),
    )
    .await
    .unwrap();

    let mod_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Moderation,
            "moderation.warning_created",
            "Warned TargetBob",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, "TargetBob")
        .details(serde_json::json!({ "severity": "yellow" })),
    )
    .await
    .unwrap();

    // Direct DELETE must fail.
    let direct_del = sqlx::query("DELETE FROM admin_audit_logs WHERE id = $1")
        .bind(xp_id)
        .execute(&pool)
        .await;
    assert!(
        direct_del.is_err(),
        "Direct DELETE must be blocked by trigger"
    );

    // Direct UPDATE must fail.
    let direct_upd = sqlx::query("UPDATE admin_audit_logs SET summary = 'tampered' WHERE id = $1")
        .bind(xp_id)
        .execute(&pool)
        .await;
    assert!(
        direct_upd.is_err(),
        "Direct UPDATE must be blocked by trigger"
    );

    // Even with purge GUC enabled, arbitrary summary/details tampering must fail.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let tamper_summary =
            sqlx::query("UPDATE admin_audit_logs SET summary = 'rewritten' WHERE id = $1")
                .bind(xp_id)
                .execute(&mut *tx)
                .await;
        assert!(
            tamper_summary.is_err(),
            "Summary rewrite must be blocked even with wlm.allow_admin_audit_purge = 'on'"
        );
        tx.rollback().await.unwrap();
    }

    // Even with purge GUC enabled, arbitrary details mutation must fail.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let tamper_details = sqlx::query(
            "UPDATE admin_audit_logs SET details = '{\"tampered\":true}'::jsonb WHERE id = $1",
        )
        .bind(xp_id)
        .execute(&mut *tx)
        .await;
        assert!(
            tamper_details.is_err(),
            "Arbitrary details overwrite must be blocked even with purge GUC"
        );
        tx.rollback().await.unwrap();
    }

    // Target scrub on an exempt category (`moderation`) must fail even with purge GUC.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let scrub_exempt = sqlx::query(
            "UPDATE admin_audit_logs SET target_user_id = NULL, target_label = '[erased]' WHERE id = $1",
        )
        .bind(mod_id)
        .execute(&mut *tx)
        .await;
        assert!(
            scrub_exempt.is_err(),
            "Target scrub on exempt moderation category must be blocked"
        );
        tx.rollback().await.unwrap();
    }

    // Valid GDPR actor scrub on moderation row succeeds under purge GUC.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE admin_audit_logs SET actor_id = NULL, actor_name = '[erased]' WHERE id = $1",
        )
        .bind(mod_id)
        .execute(&mut *tx)
        .await
        .expect("Valid GDPR actor anonymization must succeed");
        tx.commit().await.unwrap();
    }

    // Valid GDPR non-exempt target scrub on xp row succeeds under purge GUC.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            r#"
            UPDATE admin_audit_logs
            SET target_user_id = NULL,
                target_label = '[erased]',
                details = ((details || '{"_target_erased":true}'::jsonb)
                           - 'member_id' - 'user_id' - 'username' - 'masked_email')
            WHERE id = $1
            "#,
        )
        .bind(xp_id)
        .execute(&mut *tx)
        .await
        .expect("Valid GDPR non-exempt target scrub must succeed");
        tx.commit().await.unwrap();
    }

    // Valid retention DELETE succeeds under purge GUC.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM admin_audit_logs WHERE id = $1")
            .bind(xp_id)
            .execute(&mut *tx)
            .await
            .expect("Retention DELETE under purge GUC must succeed");
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn multi_filter_search_pagination_validation_and_facets() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());
    let admin_cookie = grant_guild_session(
        &state,
        "sess-filter-admin",
        ADMIN_A_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;

    // Seed 5 entries in Guild A with diverse metadata + LIKE metacharacters.
    let id1 = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Config,
            "config.settings_updated",
            "Raised cap by 100% in #general",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target(AuditTargetType::Settings, "guild", "Guild Settings")
        .source(AuditSource::Dashboard),
    )
    .await
    .unwrap();

    let id2 = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Moderation,
            "moderation.warning_created",
            "Warned user_alpha for foo_bar violation",
        )
        .actor(Some(MOD_UID), "ModCharlie")
        .target_member(TARGET_UID, "user_alpha")
        .source(AuditSource::Discord)
        .details(serde_json::json!({ "severity": "red" })),
    )
    .await
    .unwrap();

    let id3 = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Xp,
            "xp.member_adjusted",
            r"Path C:\temp\xp bonus applied",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, "user_alpha")
        .source(AuditSource::Dashboard),
    )
    .await
    .unwrap();

    let id4 = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Roles,
            "roles.member_promoted",
            "Promoted member to Moderator",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(MEMBER_UID, "MemberDan")
        .source(AuditSource::Discord),
    )
    .await
    .unwrap();

    let id5 = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Config,
            "config.panel_posted",
            "Posted waiting room panel",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target(AuditTargetType::Channel, "555000111", "#waiting-room")
        .source(AuditSource::Dashboard),
    )
    .await
    .unwrap();

    let router = api::build_router(state);

    // Full list check: verify locked JSON contract fields & counts.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log?limit=2")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json = body_json(resp).await;
    assert_eq!(json["total_count"], 5);
    assert_eq!(json["limit"], 2);
    assert_eq!(json["offset"], 0);
    assert_eq!(json["summary"]["total_all"], 5);
    assert_eq!(json["summary"]["last_24h"], 5);
    assert_eq!(json["summary"]["distinct_actors_24h"], 2);
    assert_eq!(json["summary"]["by_category"]["config"], 2);
    assert_eq!(json["summary"]["by_source"]["dashboard"], 3);
    assert_eq!(json["summary"]["by_source"]["discord"], 2);
    assert_eq!(json["categories"].as_array().unwrap().len(), 12);
    assert!(
        json["available_actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "config.settings_updated")
    );

    // Keyset pagination via `before_id` walks descending without gaps/duplicates.
    let page1_entries = json["entries"].as_array().unwrap();
    assert_eq!(page1_entries.len(), 2);
    assert_eq!(page1_entries[0]["id"], id5);
    assert_eq!(page1_entries[1]["id"], id4);
    assert_eq!(page1_entries[0]["guild_id"], GUILD_A.to_string());
    assert_eq!(page1_entries[0]["actor_id"], ADMIN_A_UID.to_string());
    let next_before = json["next_before_id"].as_i64().unwrap();
    assert_eq!(next_before, id4);

    let page2_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/audit-log?limit=2&before_id={next_before}"))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page2_resp.status(), StatusCode::OK);
    let page2 = body_json(page2_resp).await;
    let page2_entries = page2["entries"].as_array().unwrap();
    assert_eq!(page2_entries.len(), 2);
    assert_eq!(page2_entries[0]["id"], id3);
    assert_eq!(page2_entries[1]["id"], id2);

    // LIKE metacharacter escaping: `%`, `_`, `\` must match literally, not as wildcards.
    let pct_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log?q=100%25")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pct_resp.status(), StatusCode::OK);
    let pct_json = body_json(pct_resp).await;
    assert_eq!(pct_json["total_count"], 1);
    assert_eq!(pct_json["entries"][0]["id"], id1);

    let under_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log?q=foo_bar")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let under_json = body_json(under_resp).await;
    assert_eq!(under_json["total_count"], 1);
    assert_eq!(under_json["entries"][0]["id"], id2);

    // Verify plain `%` alone does NOT match all 5 rows (only the row actually containing `%`).
    let bare_pct_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log?q=%25")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bare_pct_json = body_json(bare_pct_resp).await;
    assert_eq!(bare_pct_json["total_count"], 1);

    let slash_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log?q=C%3A%5Ctemp")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let slash_json = body_json(slash_resp).await;
    assert_eq!(slash_json["total_count"], 1);
    assert_eq!(slash_json["entries"][0]["id"], id3);

    // Combined filters: category + source + actor_id + target_user_id + target_type.
    let combo_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/audit-log?category=moderation&source=discord&actor_id={MOD_UID}&target_user_id={TARGET_UID}&target_type=member"
                ))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(combo_resp.status(), StatusCode::OK);
    let combo = body_json(combo_resp).await;
    assert_eq!(combo["total_count"], 1);
    assert_eq!(combo["entries"][0]["id"], id2);
    assert_eq!(combo["entries"][0]["details"]["severity"], "red");

    // Validation errors -> 400 Bad Request.
    for bad_uri in [
        format!("/api/audit-log?before_id={id5}&offset=1"),
        "/api/audit-log?from=2026-12-10&to=2026-12-01".to_string(),
        "/api/audit-log?category=bogus".to_string(),
        "/api/audit-log?source=bogus".to_string(),
        "/api/audit-log?target_type=bogus".to_string(),
        "/api/audit-log?actor_id=not-a-snowflake".to_string(),
        "/api/audit-log?target_user_id=0".to_string(),
    ] {
        let bad_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&bad_uri)
                    .header(header::COOKIE, &admin_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            bad_resp.status(),
            StatusCode::BAD_REQUEST,
            "Expected 400 for {bad_uri}"
        );
    }
}

#[tokio::test]
async fn rbac_and_multi_guild_tenant_isolation() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());

    let member_cookie =
        common::create_signed_member_session_cookie(&state, "sess-rbac-member", MEMBER_UID, true)
            .await;
    let ww_cookie =
        grant_guild_session(&state, "sess-rbac-ww", WW_UID, GUILD_A, false, false, true).await;
    let mod_cookie = grant_guild_session(
        &state,
        "sess-rbac-mod",
        MOD_UID,
        GUILD_A,
        false,
        true,
        false,
    )
    .await;
    let admin_a_cookie = grant_guild_session(
        &state,
        "sess-rbac-admin-a",
        ADMIN_A_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;
    let owner_cookie = grant_guild_session(
        &state,
        "sess-rbac-owner",
        OWNER_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;

    let id_a = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(GUILD_A, AuditCategory::Config, "config.a", "Guild A action")
            .actor(Some(ADMIN_A_UID), "AdminA"),
    )
    .await
    .unwrap();
    let id_b = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(GUILD_B, AuditCategory::Config, "config.b", "Guild B secret")
            .actor(Some(ADMIN_B_UID), "AdminB"),
    )
    .await
    .unwrap();
    let id_global = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            0,
            AuditCategory::Owner,
            "owner.network_created",
            "Global net",
        )
        .actor(Some(OWNER_UID), "BotOwner"),
    )
    .await
    .unwrap();

    let router = api::build_router(state);

    // Unauthenticated callers must receive 401 across every audit log endpoint.
    for anon_uri in [
        "/api/audit-log".to_string(),
        format!("/api/audit-log/{id_a}"),
        "/api/audit-log/export.csv".to_string(),
        "/api/owner/audit-log".to_string(),
        format!("/api/guilds/{GUILD_B}/audit-log"),
        format!("/api/guilds/{GUILD_B}/audit-log/export.csv"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&anon_uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "unauthenticated caller must get 401 on {anon_uri}"
        );
    }

    // Shared-router cross-guild tenant isolation: Guild A admin must get 403 on Guild B routes.
    for cross_guild_uri in [
        format!("/api/guilds/{GUILD_B}/audit-log"),
        format!("/api/guilds/{GUILD_B}/audit-log/{id_b}"),
        format!("/api/guilds/{GUILD_B}/audit-log/export.csv"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&cross_guild_uri)
                    .header(header::COOKIE, &admin_a_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "Guild A admin must get 403 on cross-guild route {cross_guild_uri}"
        );
    }

    // Member, Welcome Wagon, and Moderator are ALL forbidden on audit endpoints.
    for (role_label, cookie) in [
        ("member", &member_cookie),
        ("welcome_wagon", &ww_cookie),
        ("moderator", &mod_cookie),
    ] {
        for uri in [
            "/api/audit-log".to_string(),
            format!("/api/audit-log/{id_a}"),
            "/api/audit-log/export.csv".to_string(),
            "/api/owner/audit-log".to_string(),
        ] {
            let resp = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(&uri)
                        .header(header::COOKIE, cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::FORBIDDEN,
                "{role_label} must get 403 on {uri}"
            );
        }
    }

    // Guild A admin: sees Guild A entry, gets 404 for Guild B & global entries, 403 for include_global & owner route.
    let detail_a = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/audit-log/{id_a}"))
                .header(header::COOKIE, &admin_a_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_a.status(), StatusCode::OK);
    let detail_a_json = body_json(detail_a).await;
    assert_eq!(detail_a_json["entry"]["id"], id_a);

    for hidden_id in [id_b, id_global] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/audit-log/{hidden_id}"))
                    .header(header::COOKIE, &admin_a_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "Guild A admin must get 404 for entry {hidden_id}"
        );
    }

    for owner_only_uri in [
        "/api/audit-log?include_global=true",
        "/api/audit-log/export.csv?include_global=true",
        "/api/owner/audit-log",
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(owner_only_uri)
                    .header(header::COOKIE, &admin_a_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "Non-owner admin must get 403 on {owner_only_uri}"
        );
    }

    // Bot Owner: succeeds with include_global=true (sees Guild A + Global, NOT Guild B).
    let owner_combined = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log?include_global=true")
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_combined.status(), StatusCode::OK);
    let combined_json = body_json(owner_combined).await;
    assert_eq!(combined_json["total_count"], 2);
    let ids: Vec<i64> = combined_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_i64().unwrap())
        .collect();
    assert!(ids.contains(&id_a));
    assert!(ids.contains(&id_global));
    assert!(!ids.contains(&id_b));

    // Bot Owner can also read global entry by ID and query /api/owner/audit-log.
    let owner_global_detail = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/audit-log/{id_global}"))
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_global_detail.status(), StatusCode::OK);

    let owner_global_list = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/owner/audit-log")
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_global_list.status(), StatusCode::OK);
    let ogl_json = body_json(owner_global_list).await;
    assert_eq!(ogl_json["total_count"], 1);
    assert_eq!(ogl_json["entries"][0]["id"], id_global);

    let owner_guild_b_list = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/owner/audit-log?guild_id={GUILD_B}"))
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_guild_b_list.status(), StatusCode::OK);
    let ogb_json = body_json(owner_guild_b_list).await;
    assert_eq!(ogb_json["total_count"], 1);
    assert_eq!(ogb_json["entries"][0]["id"], id_b);
}

#[tokio::test]
async fn csv_export_formula_escaping_headers_and_self_audit() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());
    let admin_cookie = grant_guild_session(
        &state,
        "sess-csv-admin",
        ADMIN_A_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;

    db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Config,
            "config.settings_updated",
            "=CMD|' /C calc'!A0",
        )
        .actor(Some(ADMIN_A_UID), "+EvilActor")
        .target(AuditTargetType::Settings, "guild", "@SUM(A1:A2)")
        .details(serde_json::json!({ "formula": "-1+1" })),
    )
    .await
    .unwrap();

    let router = api::build_router(state);
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log/export.csv")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap(),
        "text/csv; charset=utf-8"
    );
    let disp = resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        disp.starts_with(&format!("attachment; filename=\"wlm-audit-log-{GUILD_A}-"))
            && disp.ends_with(".csv\""),
        "Unexpected Content-Disposition: {disp}"
    );
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap(),
        "no-store"
    );
    assert_eq!(
        resp.headers()
            .get("x-wlm-truncated")
            .unwrap()
            .to_str()
            .unwrap(),
        "false"
    );

    let csv_body = body_text(resp).await;
    assert!(
        csv_body.starts_with('\u{feff}'),
        "CSV must start with UTF-8 BOM"
    );
    assert!(
        csv_body.contains("'=CMD|' /C calc'!A0"),
        "Formula summary must be escaped with leading apostrophe"
    );
    assert!(
        csv_body.contains("'+EvilActor"),
        "Leading + actor name must be escaped"
    );
    assert!(
        csv_body.contains("'@SUM(A1:A2)"),
        "Leading @ target label must be escaped"
    );
    assert!(
        csv_body.contains(&format!("'{GUILD_A}")),
        "Guild snowflake must be apostrophe-prefixed to prevent Excel precision loss"
    );
    assert!(
        !csv_body.contains("security.audit_log_exported"),
        "Exported CSV must not contain its own export audit event"
    );

    // Immediately afterward, `security.audit_log_exported` must exist in admin_audit_logs.
    let export_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'security.audit_log_exported'",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(export_count, 1);
}

#[tokio::test]
async fn csv_export_truncates_at_5000_rows_and_sets_truncated_header_true() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());
    let admin_cookie = grant_guild_session(
        &state,
        "sess-csv-trunc-admin",
        ADMIN_A_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;

    // Seed 5,001 rows in one set-based SQL statement to cross AUDIT_CSV_MAX_ROWS (5,000).
    sqlx::query(
        r#"
        INSERT INTO admin_audit_logs (
            guild_id, actor_id, actor_name, category, action,
            target_type, target_id, target_user_id, target_label,
            summary, details, source, created_at
        )
        SELECT
            $1, $2, 'BulkAdmin', 'config', 'config.bulk_seed',
            'settings', 'guild', NULL, 'Guild Settings',
            'Bulk row #' || g::text, '{}'::jsonb, 'dashboard', utc_now_iso()
        FROM generate_series(1, 5001) AS g
        "#,
    )
    .bind(GUILD_A as i64)
    .bind(ADMIN_A_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    let router = api::build_router(state);
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/audit-log/export.csv")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-wlm-truncated")
            .unwrap()
            .to_str()
            .unwrap(),
        "true",
        "5,001-row export must set X-WLM-Truncated: true"
    );

    let csv_body = body_text(resp).await;
    let line_count = csv_body.lines().count();
    assert_eq!(
        line_count,
        1 + db::admin_audit::AUDIT_CSV_MAX_ROWS,
        "CSV must contain header plus exactly AUDIT_CSV_MAX_ROWS (5,000) data rows"
    );

    let (exported_details,): (String,) = sqlx::query_as(
        "SELECT details::text FROM admin_audit_logs WHERE guild_id = $1 AND action = 'security.audit_log_exported' ORDER BY id DESC LIMIT 1",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    let parsed: Value = serde_json::from_str(&exported_details).unwrap();
    assert_eq!(parsed["exported_rows"], db::admin_audit::AUDIT_CSV_MAX_ROWS);
    assert_eq!(parsed["truncated"], true);
}

#[tokio::test]
async fn gdpr_export_exclusion_erasure_and_retention_invariants() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    // 1. TARGET_UID as actor on both config and moderation rows.
    let actor_cfg_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Config,
            "config.settings_updated",
            "Changed prefix",
        )
        .actor(Some(TARGET_UID), "FormerStaffTarget"),
    )
    .await
    .unwrap();

    // 2. TARGET_UID as target on non-exempt category (xp) with PII keys in details.
    let xp_target_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Xp,
            "xp.member_adjusted",
            "Adjusted XP",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, "FormerStaffTarget")
        .details(serde_json::json!({
            "member_id": TARGET_UID.to_string(),
            "user_id": TARGET_UID.to_string(),
            "username": "FormerStaffTarget",
            "masked_email": "f***@example.com",
            "xp_delta": 250,
        })),
    )
    .await
    .unwrap();

    // 3. TARGET_UID as target on exempt categories (moderation, automod, privacy).
    let mod_target_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Moderation,
            "moderation.warning_created",
            "Safety warning",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, "FormerStaffTarget"),
    )
    .await
    .unwrap();

    let automod_target_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Automod,
            "automod.rule_updated",
            "Safety automod action",
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, "FormerStaffTarget"),
    )
    .await
    .unwrap();

    // Member GDPR export (Art. 15 / PRIV-04) exports ONLY non-exempt `admin_audit_logs` rows
    // where `target_user_id = TARGET_UID`, excluding actor-only rows, exempt safety categories
    // (`moderation`, `automod`, `privacy`), and staff actor identity (`actor_id` / `actor_name`).
    let scope = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    let export_json = db::privacy::export_member_data_scoped(&pool, TARGET_UID, &scope)
        .await
        .unwrap();
    let export_str = serde_json::to_string(&export_json).unwrap();
    let exported_audit = export_json.sections["admin_audit_logs"]
        .as_array()
        .expect("admin_audit_logs section must be an array");
    assert_eq!(
        exported_audit.len(),
        1,
        "member GDPR export must include only non-exempt target admin_audit_logs rows"
    );
    assert_eq!(exported_audit[0]["id"].as_i64(), Some(xp_target_id));
    assert_eq!(exported_audit[0]["category"].as_str(), Some("xp"));
    assert!(
        exported_audit[0].get("actor_id").is_none()
            && exported_audit[0].get("actor_name").is_none(),
        "member GDPR export must not expose staff actor fields on admin_audit_logs"
    );
    assert!(
        !export_str.contains("Changed prefix"),
        "Actor-only admin audit summary must not leak into member GDPR export"
    );
    assert!(
        !export_str.contains("Safety warning") && !export_str.contains("Safety automod action"),
        "Exempt moderation/automod audit rows must never leak into member GDPR export"
    );
    assert!(
        !export_str.contains("AdminAlice"),
        "Staff actor name must never leak into member GDPR export"
    );

    // Preview erasure accurately reports actor, non-exempt target, and exempt target counts.
    let preview = db::privacy::preview_member_erasure_scoped(&pool, TARGET_UID, &scope)
        .await
        .unwrap();
    let step_count = |name: &str| -> i64 {
        preview
            .steps
            .iter()
            .find(|s| s.category == name)
            .map(|s| s.row_count)
            .unwrap_or(-1)
    };
    assert_eq!(step_count("admin_audit_actor_refs"), 1);
    assert_eq!(step_count("admin_audit_target_non_exempt"), 1);
    assert_eq!(step_count("admin_audit_target_exempt"), 2);

    // Execute Art. 17 erasure.
    let (exec_report, _revoked_guilds) =
        db::privacy::execute_member_erasure_scoped(&pool, TARGET_UID, &scope)
            .await
            .unwrap();
    assert!(
        exec_report
            .steps
            .iter()
            .any(|s| s.category == "admin_audit_actor_refs" && s.row_count == 1)
    );

    // Verify actor row scrubbed.
    let actor_row = db::admin_audit::get_by_id(&pool, GUILD_A, actor_cfg_id, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actor_row.actor_id, None);
    assert_eq!(actor_row.actor_name, "[erased]");
    assert_eq!(actor_row.summary, "Changed prefix");

    // Verify non-exempt target row scrubbed + details PII stripped while preserving xp_delta.
    let xp_row = db::admin_audit::get_by_id(&pool, GUILD_A, xp_target_id, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(xp_row.target_user_id, None);
    assert_eq!(xp_row.target_label, "[erased]");
    let xp_details = xp_row.parsed_details();
    assert_eq!(xp_details["_target_erased"], true);
    assert!(xp_details.get("member_id").is_none());
    assert!(xp_details.get("user_id").is_none());
    assert!(xp_details.get("username").is_none());
    assert!(xp_details.get("masked_email").is_none());
    assert_eq!(xp_details["xp_delta"], 250);

    // Verify exempt rows (moderation & automod) retain intact target metadata.
    for exempt_id in [mod_target_id, automod_target_id] {
        let row = db::admin_audit::get_by_id(&pool, GUILD_A, exempt_id, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.target_user_id, Some(TARGET_UID as i64));
        assert_eq!(row.target_label, "FormerStaffTarget");
    }

    // Retention cleanup: 365-day floor for guild rows + separate global pruning for guild_id = 0.
    let old_ts = (Utc::now() - Duration::days(400))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mid_ts = (Utc::now() - Duration::days(100))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let insert_dated = |gid: i64, cat: &'static str, act: &'static str, ts: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                r#"
                INSERT INTO admin_audit_logs (
                    guild_id, actor_id, actor_name, category, action,
                    target_type, target_id, target_user_id, target_label,
                    summary, details, source, created_at
                )
                VALUES ($1, NULL, 'System', $2, $3, NULL, NULL, NULL, '', 'aged log', '{}'::jsonb, 'system', $4)
                RETURNING id
                "#,
            )
            .bind(gid)
            .bind(cat)
            .bind(act)
            .bind(ts)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    let old_guild_id = insert_dated(GUILD_A as i64, "config", "config.old", old_ts.clone()).await;
    let mid_guild_id = insert_dated(GUILD_A as i64, "config", "config.mid", mid_ts.clone()).await;
    let old_global_id = insert_dated(0, "owner", "owner.old", old_ts).await;
    let mid_global_id = insert_dated(0, "owner", "owner.mid", mid_ts).await;

    // Configure guild retention to 90 days -> admin_audit_logs must STILL obey 365-day floor!
    let _ = db::privacy::get_privacy_settings(&pool, GUILD_A)
        .await
        .unwrap();
    db::privacy::upsert_privacy_settings(
        &pool,
        GUILD_A,
        &PrivacySettingsUpdate {
            public_dsr_url: None,
            retention_days: 90,
            dsr_archive_days: 365,
        },
    )
    .await
    .unwrap();

    let retention_report = db::privacy::run_retention_cleanup(&pool, GUILD_A, HASH_SECRET)
        .await
        .unwrap();
    assert_eq!(retention_report.admin_audit_logs_pruned, 1);

    assert!(
        db::admin_audit::get_by_id(&pool, GUILD_A, old_guild_id, false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::admin_audit::get_by_id(&pool, GUILD_A, mid_guild_id, false)
            .await
            .unwrap()
            .is_some(),
        "100-day row must be kept under 365-day minimum retention floor"
    );
    // Single-guild retention must NOT touch global guild_id = 0 rows.
    assert!(
        db::admin_audit::get_by_id(&pool, 0, old_global_id, false)
            .await
            .unwrap()
            .is_some()
    );

    // Global retention prunes the 400-day guild_id = 0 row while preserving the 100-day row.
    let global_pruned = db::privacy::prune_global_admin_audit_logs(&pool)
        .await
        .unwrap();
    assert_eq!(global_pruned, 1);
    assert!(
        db::admin_audit::get_by_id(&pool, 0, old_global_id, false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::admin_audit::get_by_id(&pool, 0, mid_global_id, false)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn end_to_end_api_instrumentation_and_privacy_redaction_smoke() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());

    let admin_cookie = grant_guild_session(
        &state,
        "sess-smoke-admin",
        ADMIN_A_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;
    let owner_cookie = grant_guild_session(
        &state,
        "sess-smoke-owner",
        OWNER_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;

    let router = api::build_router(state.clone());

    // 1. PUT /api/config -> config.settings_updated
    let cfg_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 5,
                        "pronoun_regex": "^[^/]+/[^/]+$",
                        "level_up_announcements": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::OK);

    // 1b. POST /api/warnings -> writes BOTH moderation_logs AND admin_audit_logs (no regression)
    let warn_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/warnings")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "user_id": TARGET_UID.to_string(),
                        "severity": "yellow",
                        "reason": "Dual-write smoke test warning",
                        "dm_user": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(warn_resp.status(), StatusCode::OK);

    let mod_log_warn_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM moderation_logs WHERE guild_id = $1 AND target_user_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        mod_log_warn_count >= 1,
        "legacy moderation_logs write must remain intact"
    );

    let audit_warn_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'moderation.warning_created' AND target_user_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_warn_count, 1);

    // 2. POST /api/members/{id}/notes -> moderation.note_added with ZERO raw note content leaked!
    let secret_note = "TOP-SECRET-STAFF-NOTE-XYZ-987";
    let note_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/members/{TARGET_UID}/notes"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "content": secret_note }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(note_resp.status(), StatusCode::CREATED);

    let note_audit_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT summary, details::text FROM admin_audit_logs WHERE guild_id = $1 AND action = 'moderation.note_added'",
    )
    .bind(GUILD_A as i64)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(note_audit_rows.len(), 1);
    assert!(!note_audit_rows[0].0.contains(secret_note));
    assert!(!note_audit_rows[0].1.contains(secret_note));

    // 3. POST /api/owner/networks -> owner.network_created at guild_id = 0
    let net_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/owner/networks")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "Audit Test Network",
                        "description": "Smoke test"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(net_resp.status(), StatusCode::CREATED);

    let owner_net_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = 0 AND action = 'owner.network_created'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(owner_net_count, 1);

    // 4. DSR verify + update (with sensitive admin_notes) + fail-closed export
    let (dsr, _created) = db::privacy::submit_dsr(
        &pool,
        GUILD_A,
        TARGET_UID,
        Some("target_user"),
        "access",
        Some("Please export my data"),
    )
    .await
    .unwrap();

    db::privacy::verify_dsr_identity_with_audit(&pool, GUILD_A, dsr.id, ADMIN_A_UID)
        .await
        .unwrap();

    let private_admin_note = "PRIVATE-DSR-ADMIN-NOTE-DO-NOT-LOG";
    db::privacy::update_dsr_with_audit(
        &pool,
        GUILD_A,
        dsr.id,
        ADMIN_A_UID,
        Some("in_progress"),
        Some(private_admin_note),
    )
    .await
    .unwrap();

    let dsr_upd_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT summary, details::text FROM admin_audit_logs WHERE guild_id = $1 AND action = 'privacy.dsr_updated'",
    )
    .bind(GUILD_A as i64)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(dsr_upd_rows.len(), 1);
    assert!(!dsr_upd_rows[0].0.contains(private_admin_note));
    assert!(!dsr_upd_rows[0].1.contains(private_admin_note));

    let dsr_export_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/admin/privacy/dsrs/{}/export", dsr.id))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dsr_export_resp.status(), StatusCode::OK);

    let dsr_export_audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'privacy.dsr_data_exported'",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dsr_export_audit_count, 1);

    // 5. Verify config.settings_updated was also recorded.
    let cfg_audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'config.settings_updated'",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cfg_audit_count, 1);
}
