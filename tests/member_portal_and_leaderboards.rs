mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::goose::GooseAmmoType;
use wlm_discord_bot::db::networks::guild_scope_key;
use wlm_discord_bot::db::profiles::UpsertMemberProfileInput;
use wlm_discord_bot::state::AppState;

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};

const TEST_GUILD_ID: u64 = 1_382_491_029_384_756_289;
const OTHER_GUILD_ID: u64 = 1_382_491_029_384_756_999;

const ALICE_UID: u64 = 111_222_333_444_555_661;
const BOB_UID: u64 = 111_222_333_444_555_662;
const CHARLIE_UID: u64 = 111_222_333_444_555_663;
const DAVE_UID: u64 = 111_222_333_444_555_664;
const ADMIN_UID: u64 = 999_888_777_666_555_441;
const MOD_UID: u64 = 999_888_777_666_555_442;

fn test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), TEST_GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let text = body_text(resp).await;
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"))
}

#[tokio::test]
async fn member_portal_aggregates_stats_and_supports_non_members() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    db::guilds::upsert_guild(&pool, TEST_GUILD_ID, "Sunlit Guild", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, OTHER_GUILD_ID, "Other Guild", None, true)
        .await
        .unwrap();

    let app = api::build_router(state.clone());

    // 1. Anonymous request to /api/member/portal is rejected with 401
    let anon_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={TEST_GUILD_ID}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anon_resp.status(), StatusCode::UNAUTHORIZED);

    // 2. Seed rich cross-module state for ALICE in TEST_GUILD_ID
    let now = Utc::now();
    let scope_key = guild_scope_key(TEST_GUILD_ID);

    // XP: BOB is #1 (1200 XP), ALICE is #2 (450 XP) + ledger activity for 14-day buckets
    db::levels::set_user_xp(&pool, BOB_UID, TEST_GUILD_ID, 1_200)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, ALICE_UID, TEST_GUILD_ID, 450)
        .await
        .unwrap();
    let today_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let three_days_ago_iso = (now - chrono::Duration::days(3))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query(
        "INSERT INTO xp_ledger (guild_id, user_id, amount, source, reason, created_at)
         VALUES ($1, $2, 60, 'message', 'chat activity', $3),
                ($1, $2, 25, 'voice', 'voice study', $3),
                ($1, $2, 15, 'reaction', 'helpful reaction', $4)",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(ALICE_UID as i64)
    .bind(&today_iso)
    .bind(&three_days_ago_iso)
    .execute(&pool)
    .await
    .unwrap();
    db::levels::upsert_level_role_reward(&pool, TEST_GUILD_ID, 5, 777_000_000_000_000_005, 50)
        .await
        .unwrap();

    // Tomato Game 2.0 + 7-item pouch + active 72h Goose ammo
    db::tomato::get_or_create_stats(&pool, &scope_key, ALICE_UID)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE tomato_stats
         SET coins = 320,
             tomatoes_thrown = 18,
             tomatoes_landed = 12,
             tomatoes_dodged = 9,
             perfect_catches = 3,
             best_hit_streak = 5,
             fastest_dodge_ms = 240,
             duels_won = 4,
             duels_lost = 1,
             basil_given = 7,
             basil_received = 3,
             basil_buff_charges = 2,
             caprese_plated = 2
         WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(&scope_key)
    .bind(ALICE_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    db::tomato::add_to_inventory(&pool, &scope_key, ALICE_UID, "Fresh Basil", 4)
        .await
        .unwrap();
    db::goose::grant_ammo(
        &pool,
        TEST_GUILD_ID,
        ALICE_UID,
        GooseAmmoType::BoomerangTomato,
        2,
        None,
        72,
        now,
    )
    .await
    .unwrap();

    // Community Profile
    db::profiles::upsert_profile(
        &pool,
        TEST_GUILD_ID,
        ALICE_UID,
        &UpsertMemberProfileInput {
            display_name: "Alice Meadow".to_string(),
            pronouns: Some("she/her".to_string()),
            bio: Some("Curious learner & amateur basil farmer.".to_string()),
            location: None,
            timezone: Some("America/New_York".to_string()),
            birthday_month: Some(5),
            birthday_day: Some(14),
            avatar_url: None,
        },
    )
    .await
    .unwrap();

    // Q&A activity
    let (cat_id,): (i64,) = sqlx::query_as(
        "INSERT INTO qa_categories (guild_id, name, slug, created_by) VALUES ($1, 'General', 'general', $2) RETURNING id",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(ADMIN_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO qa_questions (guild_id, category_id, author_id, title, body, status, answer_count)
         VALUES ($1, $2, $3, 'How do I earn Fresh Basil?', 'Looking for tips!', 'approved', 2)",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(cat_id)
    .bind(ALICE_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Appealable moderation case
    db::moderation::record_action(
        &pool,
        TEST_GUILD_ID,
        "timeout",
        Some(ALICE_UID),
        None,
        ADMIN_UID,
        "Brief cooldown in general",
    )
    .await
    .unwrap();

    // Privacy restriction + consent
    db::privacy::restrictions::add_restriction(
        &pool,
        &scope_key,
        ALICE_UID,
        "birthday_announcements",
        Some("Prefer quiet birthdays"),
    )
    .await
    .unwrap();
    db::privacy::consents::grant_consent(
        &pool,
        &scope_key,
        ALICE_UID,
        "profile_data",
        "web_dashboard",
    )
    .await
    .unwrap();

    // 3. Authenticated member GET /api/member/portal returns complete aggregation
    let alice_cookie =
        create_signed_member_session_cookie(&state, "portal-alice-sess", ALICE_UID, true).await;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={TEST_GUILD_ID}"))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;

    assert_eq!(body["guild_id"], TEST_GUILD_ID.to_string());
    assert_eq!(body["is_guild_member"], true);
    assert_eq!(body["public_leaderboard_enabled"], false);

    // XP assertions
    assert_eq!(body["xp"]["xp_opted_out"], false);
    assert_eq!(body["xp"]["total_xp"], 450);
    assert_eq!(body["xp"]["all_time_rank"], 2);
    assert_eq!(body["xp"]["xp_to_next_rank"], 750);
    assert_eq!(body["xp"]["next_role_reward"]["level"], 5);
    let daily_buckets = body["xp"]["daily_xp_14d"].as_array().unwrap();
    assert_eq!(
        daily_buckets.len(),
        14,
        "expected 14 consecutive UTC day buckets"
    );
    let today_bucket = daily_buckets.last().unwrap();
    assert_eq!(today_bucket["message_xp"], 60);
    assert_eq!(today_bucket["voice_xp"], 25);
    assert_eq!(today_bucket["bonus_xp"], 450);
    assert_eq!(today_bucket["total_xp"], 535);
    let three_days_bucket = &daily_buckets[10];
    assert_eq!(three_days_bucket["reaction_xp"], 15);
    assert_eq!(three_days_bucket["total_xp"], 15);

    // Tomato & Goose assertions
    assert_eq!(body["tomato"]["coins"], 320);
    assert_eq!(body["tomato"]["tomatoes_thrown"], 18);
    assert_eq!(body["tomato"]["basil_given"], 7);
    assert_eq!(body["tomato"]["caprese_plated"], 2);
    assert_eq!(body["tomato"]["fastest_dodge_ms"], 240);
    assert_eq!(body["tomato"]["play_mode"], "full");
    let inv = body["tomato"]["inventory"].as_array().unwrap();
    assert_eq!(inv.len(), 7, "all 7 Tomato items should be listed");
    let basil_item = inv.iter().find(|i| i["name"] == "Fresh Basil").unwrap();
    assert_eq!(basil_item["quantity"], 4);
    let goose = body["tomato"]["goose_arsenal"].as_array().unwrap();
    assert_eq!(goose.len(), 1);
    assert_eq!(goose[0]["ammo_type"], "boomerang_tomato");
    assert_eq!(goose[0]["quantity"], 2);

    // Q&A assertions
    assert_eq!(body["qa"]["total_questions"], 1);
    assert_eq!(body["qa"]["approved_questions"], 1);
    assert_eq!(
        body["qa"]["recent_questions"][0]["title"],
        "How do I earn Fresh Basil?"
    );

    // Profile, Appeals & Privacy assertions
    assert_eq!(body["profile"]["has_profile"], true);
    assert_eq!(body["profile"]["display_name"], "Alice Meadow");
    assert_eq!(body["profile"]["birthday_set"], true);
    assert_eq!(body["profile"]["birthday_opted_out"], true);
    assert_eq!(body["appeals"]["total_appealable_cases"], 1);
    assert_eq!(body["supporter_privacy"]["active_restrictions_count"], 1);
    assert_eq!(body["supporter_privacy"]["active_consents_count"], 1);

    // 4. Multi-guild isolation: OTHER_GUILD_ID has zeroed stats for ALICE
    let other_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={OTHER_GUILD_ID}"))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(other_resp.status(), StatusCode::OK);
    let other_body = json_body(other_resp).await;
    assert_eq!(other_body["xp"]["total_xp"], 0);
    let other_daily = other_body["xp"]["daily_xp_14d"].as_array().unwrap();
    assert_eq!(other_daily.len(), 14);
    assert!(
        other_daily.iter().all(|b| {
            b["total_xp"] == 0
                && b["message_xp"] == 0
                && b["voice_xp"] == 0
                && b["reaction_xp"] == 0
                && b["bonus_xp"] == 0
        }),
        "OTHER_GUILD_ID daily_xp_14d must be completely zeroed and isolated from TEST_GUILD_ID"
    );
    assert_eq!(other_body["qa"]["total_questions"], 0);
    assert_eq!(other_body["profile"]["has_profile"], false);
    assert_eq!(other_body["appeals"]["total_appealable_cases"], 0);

    // 5. Non-member (kicked/banned) session STILL receives 200 OK with appeals & privacy
    let non_member_cookie =
        create_signed_member_session_cookie(&state, "portal-alice-nonmem", ALICE_UID, false).await;
    let non_member_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={TEST_GUILD_ID}"))
                .header(header::COOKIE, &non_member_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(non_member_resp.status(), StatusCode::OK);
    let non_member_body = json_body(non_member_resp).await;
    assert_eq!(non_member_body["is_guild_member"], false);
    assert_eq!(non_member_body["appeals"]["total_appealable_cases"], 1);
    assert_eq!(
        non_member_body["supporter_privacy"]["active_restrictions_count"],
        1
    );

    // 6. GET /api/member/guilds includes share_tomato_economy
    let guilds_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/member/guilds")
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guilds_resp.status(), StatusCode::OK);
    let guilds_body = json_body(guilds_resp).await;
    let first_guild = &guilds_body["guilds"][0];
    assert!(first_guild["share_tomato_economy"].is_boolean());

    // The hub distinguishes a paused profile from a profile the member never created.
    db::privacy::add_restriction_for_guild(&pool, TEST_GUILD_ID, ALICE_UID, "profile_data", None)
        .await
        .unwrap();
    let paused = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={TEST_GUILD_ID}"))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paused.status(), StatusCode::OK);
    let paused = json_body(paused).await;
    assert_eq!(paused["profile"]["paused"], true);
    assert!(paused["profile"]["display_name"].is_null());
    assert!(paused["profile"]["bio_preview"].is_null());
}

#[tokio::test]
async fn public_leaderboards_enforce_opt_in_zero_snowflakes_gdpr_and_cache_headers() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    db::guilds::upsert_guild(&pool, TEST_GUILD_ID, "Sunlit Guild", None, true)
        .await
        .unwrap();

    let app = api::build_router(state.clone());
    let scope_key = guild_scope_key(TEST_GUILD_ID);

    // 1. Default opt-out: public leaderboard guilds list is empty, meta says disabled, boards 403
    let guilds_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/leaderboard/guilds")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guilds_resp.status(), StatusCode::OK);
    assert_eq!(
        json_body(guilds_resp).await["guilds"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let meta_off = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/meta?guild_id={TEST_GUILD_ID}"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(meta_off.status(), StatusCode::OK);
    assert_eq!(json_body(meta_off).await["enabled"], false);

    for path in [
        "/api/public/leaderboard/xp",
        "/api/public/leaderboard/tomato",
    ] {
        let disabled_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{path}?guild_id={TEST_GUILD_ID}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(disabled_resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            json_body(disabled_resp).await["code"],
            "leaderboard_disabled"
        );
    }

    // 2. Non-admin moderator cannot toggle public leaderboard settings
    let mod_cookie =
        create_signed_session_cookie(&state, "mod-lb-toggle-sess", MOD_UID, false, true, false)
            .await;
    let mod_toggle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/community/public-leaderboard/settings")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-WLM-Guild-Id", TEST_GUILD_ID.to_string())
                .body(Body::from(
                    r#"{"enabled":true,"show_xp":true,"show_tomato":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_toggle.status(), StatusCode::FORBIDDEN);

    // 3. Admin enables public leaderboard settings
    let admin_cookie =
        create_signed_session_cookie(&state, "admin-lb-toggle-sess", ADMIN_UID, true, true, false)
            .await;
    let admin_toggle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/community/public-leaderboard/settings")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-WLM-Guild-Id", TEST_GUILD_ID.to_string())
                .body(Body::from(
                    r#"{"enabled":true,"show_xp":true,"show_tomato":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_toggle.status(), StatusCode::OK);
    assert_eq!(json_body(admin_toggle).await["enabled"], true);

    // Verify /guilds now includes TEST_GUILD_ID
    let guilds_on = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/leaderboard/guilds")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guilds_on.status(), StatusCode::OK);
    let guilds_on_json = json_body(guilds_on).await;
    assert_eq!(guilds_on_json["guilds"].as_array().unwrap().len(), 1);
    assert_eq!(
        guilds_on_json["guilds"][0]["guild_id"],
        TEST_GUILD_ID.to_string()
    );

    // 4. Seed 4 users:
    //    - ALICE: ranked in XP (1000) & Tomato, has Member Profile "Alice Star"
    //    - BOB: ranked in XP (500) & Tomato, NO profile -> must display "Community Member"
    //    - CHARLIE: highest XP (2500) & Tomato, but GDPR restricted for xp_tracking + game_participation -> MUST BE EXCLUDED
    //    - DAVE: highest Tomato thrown (999), but opted_out = TRUE -> MUST BE EXCLUDED
    db::levels::set_user_xp(&pool, ALICE_UID, TEST_GUILD_ID, 1_000)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, BOB_UID, TEST_GUILD_ID, 500)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, CHARLIE_UID, TEST_GUILD_ID, 2_500)
        .await
        .unwrap();

    db::profiles::upsert_profile(
        &pool,
        TEST_GUILD_ID,
        ALICE_UID,
        &UpsertMemberProfileInput {
            display_name: "Alice Star".to_string(),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    for (
        uid,
        thrown,
        landed,
        dodged,
        times_hit,
        coins,
        catches,
        streak,
        duels,
        reflex,
        basil,
        caprese,
        opted_out,
    ) in [
        (
            ALICE_UID,
            25,
            20,
            10,
            5,
            400,
            4,
            6,
            3,
            Some(180_i64),
            10,
            4,
            false,
        ),
        (
            BOB_UID,
            40,
            15,
            18,
            9,
            250,
            2,
            3,
            5,
            Some(120_i64),
            5,
            1,
            false,
        ),
        (
            CHARLIE_UID,
            800,
            700,
            600,
            100,
            9_000,
            50,
            25,
            40,
            Some(50_i64),
            90,
            30,
            false,
        ),
        (
            DAVE_UID,
            999,
            800,
            700,
            200,
            10_000,
            60,
            30,
            50,
            Some(40_i64),
            100,
            40,
            true,
        ),
    ] {
        db::tomato::get_or_create_stats(&pool, &scope_key, uid)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE tomato_stats
             SET tomatoes_thrown = $3,
                 tomatoes_landed = $4,
                 tomatoes_dodged = $5,
                 times_hit = $6,
                 coins = $7,
                 perfect_catches = $8,
                 best_hit_streak = $9,
                 duels_won = $10,
                 fastest_dodge_ms = $11,
                 basil_given = $12,
                 caprese_plated = $13,
                 opted_out = $14
             WHERE scope_key = $1 AND user_id = $2",
        )
        .bind(&scope_key)
        .bind(uid as i64)
        .bind(thrown)
        .bind(landed)
        .bind(dodged)
        .bind(times_hit)
        .bind(coins)
        .bind(catches)
        .bind(streak)
        .bind(duels)
        .bind(reflex)
        .bind(basil)
        .bind(caprese)
        .bind(opted_out)
        .execute(&pool)
        .await
        .unwrap();
    }

    db::privacy::restrictions::add_restriction(&pool, &scope_key, CHARLIE_UID, "xp_tracking", None)
        .await
        .unwrap();
    db::privacy::restrictions::add_restriction(
        &pool,
        &scope_key,
        CHARLIE_UID,
        "game_participation",
        None,
    )
    .await
    .unwrap();

    // 5. Anonymous XP leaderboard: checks Cache-Control, Vary, GDPR exclusion, fallback name, and ZERO snowflakes
    for win in ["all_time", "7d", "30d"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/public/leaderboard/xp?guild_id={TEST_GUILD_ID}&window={win}"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, no-store"
        );
        assert_eq!(
            resp.headers().get(header::VARY).unwrap(),
            "Cookie, X-WLM-Guild-Id"
        );
        let raw_text = body_text(resp).await;
        for uid in [ALICE_UID, BOB_UID, CHARLIE_UID, DAVE_UID] {
            assert!(
                !raw_text.contains(&uid.to_string()),
                "public XP leaderboard leaked snowflake {uid} in window={win}: {raw_text}"
            );
        }
        let body: serde_json::Value = serde_json::from_str(&raw_text).unwrap();
        assert_eq!(
            body["total_ranked"], 2,
            "CHARLIE must be excluded in window={win}"
        );
        let entries = body["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["display_name"], "Community Member");
        assert_eq!(entries[0]["total_xp"], 1000);
        assert_eq!(entries[0]["rank"], 1);
        assert_eq!(entries[0]["is_self"], false);
        assert_eq!(entries[1]["display_name"], "Community Member");
        assert_eq!(entries[1]["rank"], 2);
    }

    // 6. Anonymous Tomato leaderboard across ALL 11 categories: checks GDPR + opted_out exclusion & zero snowflakes
    // A profile name is no longer an identity oracle. Check ranking by score.
    let all_categories = [
        ("thrown", 40),
        ("landed", 20),
        ("dodged", 18),
        ("times_hit", 9),
        ("coins", 400),
        ("perfect_catches", 4),
        ("best_hit_streak", 6),
        ("duels_won", 5),
        ("fastest_reflex", 120),
        ("basil_given", 10),
        ("caprese_plated", 4),
    ];
    for (category, expected_first) in all_categories {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/public/leaderboard/tomato?guild_id={TEST_GUILD_ID}&category={category}"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, no-store"
        );
        let raw_text = body_text(resp).await;
        for uid in [ALICE_UID, BOB_UID, CHARLIE_UID, DAVE_UID] {
            assert!(
                !raw_text.contains(&uid.to_string()),
                "public Tomato leaderboard leaked snowflake {uid} in category={category}"
            );
        }
        let body: serde_json::Value = serde_json::from_str(&raw_text).unwrap();
        assert_eq!(
            body["total_ranked"], 2,
            "CHARLIE (GDPR) & DAVE (opted_out) must be excluded in category={category}"
        );
        assert!(!raw_text.contains("Alice Star"));
        assert_eq!(body["entries"][0]["display_name"], "Community Member");
        assert_eq!(
            body["entries"][0]["metric_value"], expected_first,
            "unexpected #1 leader for category={category}"
        );
    }

    // 7. Authenticated member sees private cache headers, is_self highlight, and my_standing
    let alice_cookie =
        create_signed_member_session_cookie(&state, "pub-lb-alice", ALICE_UID, true).await;
    let auth_xp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/xp?guild_id={TEST_GUILD_ID}&window=all_time"
                ))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(auth_xp_resp.status(), StatusCode::OK);
    assert_eq!(
        auth_xp_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "private, no-store"
    );
    let auth_xp = json_body(auth_xp_resp).await;
    assert_eq!(auth_xp["entries"][0]["is_self"], true);
    assert_eq!(auth_xp["entries"][1]["is_self"], false);
    assert_eq!(auth_xp["my_standing"]["rank"], 1);
    assert_eq!(auth_xp["my_standing"]["total_xp"], 1000);
    assert_eq!(auth_xp["my_opted_out"], false);

    let auth_tomato_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/tomato?guild_id={TEST_GUILD_ID}&category=fastest_reflex"
                ))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(auth_tomato_resp.status(), StatusCode::OK);
    assert_eq!(
        auth_tomato_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap(),
        "private, no-store"
    );
    let auth_tomato = json_body(auth_tomato_resp).await;
    assert_eq!(auth_tomato["entries"][0]["is_self"], false);
    assert_eq!(auth_tomato["entries"][1]["is_self"], true);
    assert_eq!(auth_tomato["my_standing"]["rank"], 2);
    assert_eq!(auth_tomato["my_standing"]["metric_value"], 180);
    assert_eq!(auth_tomato["my_standing"]["metric_unit"], "ms");
    assert_eq!(auth_tomato["my_opted_out"], false);

    // 8. Authenticated opted-out member (CHARLIE) receives my_opted_out: true and my_standing: null
    let charlie_cookie =
        create_signed_member_session_cookie(&state, "pub-lb-charlie", CHARLIE_UID, true).await;
    let charlie_xp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/xp?guild_id={TEST_GUILD_ID}"
                ))
                .header(header::COOKIE, &charlie_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let charlie_xp_json = json_body(charlie_xp).await;
    assert_eq!(charlie_xp_json["my_opted_out"], true);
    assert!(charlie_xp_json["my_standing"].is_null());

    // 9. Disabling show_xp individually blocks /xp with 403 while keeping /tomato at 200
    let hide_xp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/community/public-leaderboard/settings")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-WLM-Guild-Id", TEST_GUILD_ID.to_string())
                .body(Body::from(
                    r#"{"enabled":true,"show_xp":false,"show_tomato":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hide_xp.status(), StatusCode::OK);

    let xp_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/xp?guild_id={TEST_GUILD_ID}"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(xp_blocked.status(), StatusCode::FORBIDDEN);

    let tomato_still_open = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/tomato?guild_id={TEST_GUILD_ID}&category=thrown"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tomato_still_open.status(), StatusCode::OK);
}

#[tokio::test]
async fn daily_xp_14d_buckets_handle_reset_markers_cutoff_boundary_negative_xp_and_opt_out() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    db::guilds::upsert_guild(&pool, TEST_GUILD_ID, "Bucket Guild A", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, OTHER_GUILD_ID, "Bucket Guild B", None, true)
        .await
        .unwrap();

    let app = api::build_router(state.clone());
    let scope_key = guild_scope_key(TEST_GUILD_ID);

    // Pin a deterministic midday UTC timestamp for direct bucket boundary checks so tests never
    // flake near UTC midnight.
    let today_naive = Utc::now().date_naive();
    let midday_now = today_naive.and_hms_opt(12, 0, 0).unwrap().and_utc();
    let day_minus_14_late = format!(
        "{}T23:59:59Z",
        (today_naive - chrono::Duration::days(14)).format("%Y-%m-%d")
    );
    let day_minus_13_start = format!(
        "{}T00:00:00Z",
        (today_naive - chrono::Duration::days(13)).format("%Y-%m-%d")
    );
    let day_minus_2 = format!(
        "{}T10:00:00Z",
        (today_naive - chrono::Duration::days(2)).format("%Y-%m-%d")
    );
    let day_minus_1 = format!(
        "{}T10:00:00Z",
        (today_naive - chrono::Duration::days(1)).format("%Y-%m-%d")
    );
    let day_today = format!("{}T10:00:00Z", today_naive.format("%Y-%m-%d"));

    // 1. Seed pre-reset XP in TEST_GUILD_ID and active XP in OTHER_GUILD_ID.
    sqlx::query(
        "INSERT INTO xp_ledger (guild_id, user_id, amount, source, reason, created_at)
         VALUES ($1, $2, 777, 'message', 'pre-reset chat', $3),
                ($4, $2, 333, 'voice', 'other guild voice', $5)",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(ALICE_UID as i64)
    .bind(&day_minus_2)
    .bind(OTHER_GUILD_ID as i64)
    .bind(&day_today)
    .execute(&pool)
    .await
    .unwrap();

    // 2. Insert a guild-wide reset marker in TEST_GUILD_ID (must exclude pre-reset 777 XP in
    //    TEST_GUILD_ID while leaving OTHER_GUILD_ID intact).
    sqlx::query(
        "INSERT INTO xp_ledger (guild_id, user_id, amount, source, reason, created_at)
         VALUES ($1, 0, 0, 'reset', 'seasonal reset', $2)",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(&day_minus_2)
    .execute(&pool)
    .await
    .unwrap();

    // 3. Seed post-reset rows covering:
    //    - Day -14 (23:59:59Z): strictly outside the 14-day window -> EXCLUDED
    //    - Day -13 (00:00:00Z): exact start of the 14-day window -> INCLUDED at index 0
    //    - Day -1: positive message (+50) + positive admin_award (+100) + negative admin_award (-35)
    //    - Day 0 (today): voice (+25)
    sqlx::query(
        "INSERT INTO xp_ledger (guild_id, user_id, amount, source, reason, created_at)
         VALUES ($1, $2, 500, 'message', 'too old day -14', $3),
                ($1, $2, 42, 'reaction', 'exact boundary day -13', $4),
                ($1, $2, 50, 'message', 'day -1 chat', $5),
                ($1, $2, 100, 'admin_award', 'day -1 bonus', $5),
                ($1, $2, -35, 'admin_award', 'day -1 correction', $5),
                ($1, $2, 25, 'voice', 'today voice', $6)",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(ALICE_UID as i64)
    .bind(&day_minus_14_late)
    .bind(&day_minus_13_start)
    .bind(&day_minus_1)
    .bind(&day_today)
    .execute(&pool)
    .await
    .unwrap();

    let buckets_a =
        db::xp_ledger::list_user_daily_xp_buckets(&pool, ALICE_UID, TEST_GUILD_ID, 14, midday_now)
            .await
            .unwrap();
    assert_eq!(buckets_a.len(), 14);

    // Day -13 included at index 0; day -14 completely excluded.
    assert_eq!(buckets_a[0].reaction_xp, 42);
    assert_eq!(buckets_a[0].total_xp, 42);

    // Day -2 (index 11) had 777 pre-reset XP -> completely excluded by guild reset marker!
    assert_eq!(buckets_a[11].message_xp, 0);
    assert_eq!(buckets_a[11].total_xp, 0);

    // Day -1 (index 12) reflects negative admin_award adjustment: +100 - 35 = +65 bonus, +50 msg = 115.
    assert_eq!(buckets_a[12].message_xp, 50);
    assert_eq!(buckets_a[12].bonus_xp, 65);
    assert_eq!(buckets_a[12].total_xp, 115);

    // Today (index 13) includes only TEST_GUILD_ID's 25 voice XP (NOT OTHER_GUILD_ID's 333).
    assert_eq!(buckets_a[13].voice_xp, 25);
    assert_eq!(buckets_a[13].total_xp, 25);

    // Verify net sum across all 14 buckets excludes both day -14 (500) and pre-reset (777).
    let total_sum_a: i64 = buckets_a.iter().map(|b| b.total_xp).sum();
    assert_eq!(total_sum_a, 42 + 115 + 25);

    // Cross-guild isolation: OTHER_GUILD_ID still sees its own 333 voice XP unaffected by Guild A's reset.
    let buckets_b =
        db::xp_ledger::list_user_daily_xp_buckets(&pool, ALICE_UID, OTHER_GUILD_ID, 14, midday_now)
            .await
            .unwrap();
    assert_eq!(buckets_b.len(), 14);
    assert_eq!(buckets_b[13].voice_xp, 333);
    assert_eq!(buckets_b[13].total_xp, 333);
    assert_eq!(buckets_b.iter().map(|b| b.total_xp).sum::<i64>(), 333);

    // 4. Portal HTTP endpoint reflects negative-adjusted post-reset buckets before opt-out,
    //    and suppresses daily_xp_14d to [] once GDPR `xp_tracking` restriction is active!
    let alice_cookie =
        create_signed_member_session_cookie(&state, "portal-edge-alice", ALICE_UID, true).await;

    let before_opt_out = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={TEST_GUILD_ID}"))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(before_opt_out.status(), StatusCode::OK);
    let before_json = json_body(before_opt_out).await;
    assert_eq!(before_json["xp"]["xp_opted_out"], false);
    assert_eq!(
        before_json["xp"]["daily_xp_14d"].as_array().unwrap().len(),
        14
    );
    assert_eq!(before_json["xp"]["daily_xp_14d"][12]["bonus_xp"], 65);
    assert_eq!(before_json["xp"]["daily_xp_14d"][12]["total_xp"], 115);

    db::privacy::restrictions::add_restriction(
        &pool,
        &scope_key,
        ALICE_UID,
        "xp_tracking",
        Some("Opt out of XP analytics"),
    )
    .await
    .unwrap();

    let after_opt_out = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/portal?guild_id={TEST_GUILD_ID}"))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_opt_out.status(), StatusCode::OK);
    let after_json = json_body(after_opt_out).await;
    assert_eq!(after_json["xp"]["xp_opted_out"], true);
    assert_eq!(
        after_json["xp"]["daily_xp_14d"],
        serde_json::json!([]),
        "GDPR xp_tracking opt-out must suppress daily_xp_14d to an empty array"
    );
}
