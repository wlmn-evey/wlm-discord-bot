mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

fn test_state(pool: sqlx::PgPool, guild_id: u64) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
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

async fn send_json(
    router: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::COOKIE, cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn dossier_only_discloses_visible_profile_availability() {
    use wlm_discord_bot::db;

    let pool = test_pool().await;
    let gid = 1_382_491_029_384_756_291_u64;
    let uid = 999_888_777_222_u64;
    let state = test_state(pool.clone(), gid);
    let moderator =
        create_signed_session_cookie(&state, "mod-profile", 5001, false, true, false).await;
    let volunteer =
        create_signed_session_cookie(&state, "vol-profile", 5002, false, false, true).await;
    let router = api::build_router(state);
    db::profiles::upsert_profile(
        &pool,
        gid,
        uid,
        &db::profiles::UpsertMemberProfileInput {
            display_name: "Profile only".into(),
            location: Some("Synthetic City".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let dossier = format!("/api/members/{uid}");
    let profile = format!("/api/admin/member-profiles/{uid}");
    for uri in [&dossier, &profile] {
        let (status, _) = send_json(&router, "GET", uri, &volunteer, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, data) =
        send_json(&router, "GET", &dossier, &moderator, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["has_community_profile"], true);
    assert!(data.get("community_profile").is_none());
    assert!(!data.to_string().contains("Synthetic City"));
    let (status, data) =
        send_json(&router, "GET", &profile, &moderator, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["profile"]["location"], "Synthetic City");

    let scope = db::networks::guild_scope_key(gid);
    db::privacy::add_restriction(&pool, &scope, uid, "profile_data", None)
        .await
        .unwrap();
    let (status, data) =
        send_json(&router, "GET", &dossier, &moderator, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["has_community_profile"], false);
    let (status, _) = send_json(&router, "GET", &profile, &moderator, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn member_management_rbac_and_validation() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_290;
    let target_uid = "999888777111";
    let state = test_state(pool, guild_id);

    let admin_cookie =
        create_signed_session_cookie(&state, "sess-mm-admin", 5001, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-mm-mod", 5002, false, true, false).await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-mm-ww", 5003, false, false, true).await;
    let router = api::build_router(state);

    // Welcome Wagon is forbidden on all new individual management endpoints
    for (method, uri, body) in [
        ("GET", "/api/moderation/bans", serde_json::json!({})),
        (
            "POST",
            &format!("/api/members/{target_uid}/kick"),
            serde_json::json!({ "reason": "test" }),
        ),
        (
            "POST",
            &format!("/api/members/{target_uid}/ban"),
            serde_json::json!({ "reason": "test" }),
        ),
        (
            "DELETE",
            &format!("/api/members/{target_uid}/ban"),
            serde_json::json!({}),
        ),
        (
            "POST",
            &format!("/api/members/{target_uid}/roles"),
            serde_json::json!({ "add_role_ids": ["12345"] }),
        ),
        (
            "POST",
            &format!("/api/members/{target_uid}/promote"),
            serde_json::json!({ "target_role_id": "12345" }),
        ),
        (
            "POST",
            &format!("/api/members/{target_uid}/tomato"),
            serde_json::json!({ "action": { "type": "adjust_coins", "mode": "add", "amount": 50 } }),
        ),
    ] {
        let (st, _) = send_json(&router, method, uri, &ww_cookie, body).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "WW should get 403 on {method} {uri}"
        );
    }

    // Regular moderators are forbidden on Admin-only /promote and /tomato
    let (st_mod_promo, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/promote"),
        &mod_cookie,
        serde_json::json!({ "target_role_id": "12345" }),
    )
    .await;
    assert_eq!(st_mod_promo, StatusCode::FORBIDDEN);

    let (st_mod_tomato, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &mod_cookie,
        serde_json::json!({ "action": { "type": "adjust_coins", "mode": "add", "amount": 50 } }),
    )
    .await;
    assert_eq!(st_mod_tomato, StatusCode::FORBIDDEN);

    // Input validation checks (before Discord connection is required)
    let (st_blank_kick, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/kick"),
        &mod_cookie,
        serde_json::json!({ "reason": "   " }),
    )
    .await;
    assert_eq!(st_blank_kick, StatusCode::BAD_REQUEST);

    let (st_bad_purge, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/ban"),
        &mod_cookie,
        serde_json::json!({ "reason": "spam", "delete_message_seconds": 999999 }),
    )
    .await;
    assert_eq!(st_bad_purge, StatusCode::BAD_REQUEST);

    let (st_overlap_roles, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/roles"),
        &mod_cookie,
        serde_json::json!({
            "add_role_ids": ["111222333"],
            "remove_role_ids": ["111222333"]
        }),
    )
    .await;
    assert_eq!(st_overlap_roles, StatusCode::BAD_REQUEST);

    let (st_bad_dir, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/promote"),
        &admin_cookie,
        serde_json::json!({ "target_role_id": "111222333", "direction": "sideways" }),
    )
    .await;
    assert_eq!(st_bad_dir, StatusCode::BAD_REQUEST);

    // Offline bot returns 503 for live Discord actions and graceful empty list for /moderation/bans
    let (st_kick_offline, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/kick"),
        &mod_cookie,
        serde_json::json!({ "reason": "Offline check" }),
    )
    .await;
    assert_eq!(st_kick_offline, StatusCode::SERVICE_UNAVAILABLE);

    let (st_bans, bans_json) = send_json(
        &router,
        "GET",
        "/api/moderation/bans",
        &mod_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(st_bans, StatusCode::OK);
    assert_eq!(bans_json["bot_connected"], false);
    assert_eq!(bans_json["bans"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn tomato_admin_endpoints_dossier_enrichment_and_audit_logs() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_291;
    let target_uid = "999888777222";
    let state = test_state(pool, guild_id);
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-tom-admin", 5010, true, true, true).await;
    let router = api::build_router(state);

    // 1. Initial dossier shows empty tomato profile with all 7 canonical items
    let (st_init, init_json) = send_json(
        &router,
        "GET",
        &format!("/api/members/{target_uid}"),
        &admin_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(st_init, StatusCode::OK);
    assert_eq!(init_json["tomato"]["coins"], 0);
    assert_eq!(init_json["tomato"]["play_mode"], "full");
    assert_eq!(
        init_json["tomato"]["inventory"].as_array().unwrap().len(),
        7
    );
    assert_eq!(init_json["actor_permissions"]["can_manage_tomato"], true);

    // 2. Grant coins, deduct beyond 0 (clamped), set exact, reset
    let (st, res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": { "type": "adjust_coins", "mode": "add", "amount": 250 },
            "reason": "Community contest prize"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["tomato"]["coins"], 250);

    let (st, res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": { "type": "adjust_coins", "mode": "add", "amount": -500 }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["tomato"]["coins"], 0);

    let (st, res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": { "type": "adjust_coins", "mode": "set", "amount": 1337 }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["tomato"]["coins"], 1337);

    // 3. Grant tomatoes & verify Umbrella cap enforcement + bypass_cap override
    let (st, res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": {
                "type": "adjust_item",
                "item_name": "Golden Tomato",
                "mode": "add",
                "quantity": 4
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let golden_qty = res["tomato"]["inventory"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item_name"] == "Golden Tomato")
        .unwrap()["quantity"]
        .as_i64()
        .unwrap();
    assert_eq!(golden_qty, 4);

    let (st, res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": {
                "type": "adjust_item",
                "item_name": "Tomato Umbrella",
                "mode": "add",
                "quantity": 5,
                "bypass_cap": false
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let umb_qty = res["tomato"]["inventory"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item_name"] == "Tomato Umbrella")
        .unwrap()["quantity"]
        .as_i64()
        .unwrap();
    assert_eq!(umb_qty, 3); // capped at SHOP_UMBRELLA_MAX

    let (st, res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": {
                "type": "adjust_item",
                "item_name": "Tomato Umbrella",
                "mode": "add",
                "quantity": 2,
                "bypass_cap": true
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let umb_qty_after = res["tomato"]["inventory"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item_name"] == "Tomato Umbrella")
        .unwrap()["quantity"]
        .as_i64()
        .unwrap();
    assert_eq!(umb_qty_after, 5);

    // Invalid item name rejected with 400
    let (st_bad_item, _) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": {
                "type": "adjust_item",
                "item_name": "Pineapple Pizza",
                "mode": "add",
                "quantity": 1
            }
        }),
    )
    .await;
    assert_eq!(st_bad_item, StatusCode::BAD_REQUEST);

    // 4. Drop 15 bonus lootboxes -> Golden pity guarantees at least 1 Golden Tomato pulled
    let (st_box, box_res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": { "type": "grant_lootboxes", "count": 15 },
            "reason": "Birthday drop"
        }),
    )
    .await;
    assert_eq!(st_box, StatusCode::OK);
    let rolled = box_res["rolled_items"].as_array().unwrap();
    let total_pulled: i64 = rolled.iter().map(|i| i["quantity"].as_i64().unwrap()).sum();
    assert_eq!(total_pulled, 15);
    assert!(
        rolled.iter().any(|i| i["item_name"] == "Golden Tomato"),
        "15 lootboxes must guarantee at least 1 Golden Tomato via pity"
    );

    // 5. Play mode & daily streak restoration
    let (st_mode, mode_res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": { "type": "set_play_mode", "mode": "basil_only" }
        }),
    )
    .await;
    assert_eq!(st_mode, StatusCode::OK);
    assert_eq!(mode_res["tomato"]["play_mode"], "basil_only");

    let (st_daily, daily_res) = send_json(
        &router,
        "POST",
        &format!("/api/members/{target_uid}/tomato"),
        &admin_cookie,
        serde_json::json!({
            "action": { "type": "reset_daily", "restore_streak": 12 }
        }),
    )
    .await;
    assert_eq!(st_daily, StatusCode::OK);
    assert_eq!(daily_res["tomato"]["daily_streak"], 12);
    assert_eq!(daily_res["tomato"]["effective_daily_streak"], 12);
    assert_eq!(daily_res["tomato"]["best_daily_streak"], 12);

    // 6. Audit logs record tomato_adjust and exclude it when disciplinary_only=true
    let (st_logs, logs_all) = send_json(
        &router,
        "GET",
        &format!("/api/moderation/logs?target_user_id={target_uid}&action=tomato_adjust"),
        &admin_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(st_logs, StatusCode::OK);
    assert!(logs_all["total_count"].as_i64().unwrap() >= 7);

    let (st_disc, logs_disc) = send_json(
        &router,
        "GET",
        &format!("/api/moderation/logs?target_user_id={target_uid}&disciplinary_only=true"),
        &admin_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK);
    assert_eq!(logs_disc["total_count"].as_i64().unwrap(), 0);
}

#[tokio::test]
async fn member_directory_stats_csv_and_bulk_roles_rbac_and_validation() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_292;
    let state = test_state(pool.clone(), guild_id);

    // Seed DB records to verify bulk snapshot helper queries work cleanly against PostgreSQL
    wlm_discord_bot::db::levels::set_user_xp(&pool, 7001, guild_id, 1200)
        .await
        .unwrap();
    wlm_discord_bot::db::warnings::add_user_warning(
        &pool,
        guild_id,
        7001,
        None,
        5001,
        "First warning",
        wlm_discord_bot::db::warnings::FlagType::Yellow,
    )
    .await
    .unwrap();
    wlm_discord_bot::db::warnings::add_user_warning(
        &pool,
        guild_id,
        7001,
        None,
        5001,
        "Serious warning",
        wlm_discord_bot::db::warnings::FlagType::Red,
    )
    .await
    .unwrap();
    wlm_discord_bot::db::notes::add_note(&pool, guild_id, 7001, 5001, "Mod", "Private context")
        .await
        .unwrap();
    let scope_key = wlm_discord_bot::db::networks::guild_scope_key(guild_id);
    wlm_discord_bot::db::tomato::admin_adjust_coins(
        &pool,
        &scope_key,
        7001,
        wlm_discord_bot::db::tomato::CoinAdjustMode::Set,
        320,
    )
    .await
    .unwrap();

    let profiles = wlm_discord_bot::db::levels::get_all_guild_user_profiles(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(profiles.get(&7001).unwrap().xp, 1200);
    let warn_counts = wlm_discord_bot::db::warnings::get_user_warning_counts(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(warn_counts.get(&7001).unwrap().active, 2);
    assert_eq!(warn_counts.get(&7001).unwrap().active_red, 1);
    let note_counts = wlm_discord_bot::db::notes::get_user_note_counts(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(*note_counts.get(&7001).unwrap(), 1);
    let tomato_briefs =
        wlm_discord_bot::db::tomato::get_all_member_tomato_briefs(&pool, &scope_key, guild_id)
            .await
            .unwrap();
    assert_eq!(tomato_briefs.get(&7001).unwrap().coins, 320);

    let mod_cookie =
        create_signed_session_cookie(&state, "sess-dir-mod", 5020, false, true, false).await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-dir-ww", 5021, false, false, true).await;
    let router = api::build_router(state);

    // 1. All staff (including Welcome Wagon) can access /directory, /stats, and /directory.csv
    let (st_ww_dir, ww_dir) = send_json(
        &router,
        "GET",
        "/api/members/directory",
        &ww_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(st_ww_dir, StatusCode::OK);
    assert_eq!(ww_dir["bot_connected"], false);
    assert_eq!(ww_dir["can_moderate"], false);
    assert_eq!(ww_dir["can_manage_welcome_wagon"], true);

    let (st_ww_stats, ww_stats) = send_json(
        &router,
        "GET",
        "/api/members/stats",
        &ww_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(st_ww_stats, StatusCode::OK);
    assert!(
        ww_stats["moderation"].is_null(),
        "Welcome Wagon stats must redact moderation snapshot"
    );
    assert_eq!(ww_stats["join_timeline"].as_array().unwrap().len(), 12);

    let (st_mod_stats, mod_stats) = send_json(
        &router,
        "GET",
        "/api/members/stats",
        &mod_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(st_mod_stats, StatusCode::OK);
    assert!(
        mod_stats["moderation"].is_object(),
        "Moderator stats must include moderation snapshot"
    );

    // 2. Non-moderators cannot filter or sort by warnings/notes/timeouts (prevents side-channel probing)
    for forbidden_uri in [
        "/api/members/directory?status=warned",
        "/api/members/directory?status=noted",
        "/api/members/directory?status=timed_out",
        "/api/members/directory?sort=warnings",
        "/api/members/directory.csv?status=warned",
        "/api/members/directory.csv?status=timed_out",
    ] {
        let (st, _) = send_json(
            &router,
            "GET",
            forbidden_uri,
            &ww_cookie,
            serde_json::json!({}),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "WW should be forbidden on {forbidden_uri}"
        );
    }

    // 3. Invalid filter / sort / role_id params return 400
    for bad_uri in [
        "/api/members/directory?status=bogus",
        "/api/members/directory?sort=invalid_col",
        "/api/members/directory?dir=sideways",
        "/api/members/directory?presence=invisible",
        "/api/members/directory?role_id=not-a-snowflake",
    ] {
        let (st, _) = send_json(&router, "GET", bad_uri, &mod_cookie, serde_json::json!({})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad_uri}");
    }

    // 4. CSV export omits warning/note headers for WW and includes them for Moderators
    let ww_csv_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/directory.csv")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_csv_resp.status(), StatusCode::OK);
    assert_eq!(ww_csv_resp.headers()["x-wlm-truncated"], "true");
    assert!(
        ww_csv_resp.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("-partial.csv")
    );
    assert!(
        ww_csv_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/csv")
    );
    let ww_csv_text = String::from_utf8(
        ww_csv_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!ww_csv_text.contains("Active Warnings"));

    let mod_csv_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/directory.csv")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_csv_resp.status(), StatusCode::OK);
    let mod_csv_text = String::from_utf8(
        mod_csv_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(mod_csv_text.contains("Active Warnings,Total Warnings,Staff Notes"));

    // 5. Bulk roles RBAC & validation
    let (st_ww_bulk, _) = send_json(
        &router,
        "POST",
        "/api/members/bulk/roles",
        &ww_cookie,
        serde_json::json!({
            "user_ids": ["111222333"],
            "role_id": "444555666",
            "mode": "add"
        }),
    )
    .await;
    assert_eq!(st_ww_bulk, StatusCode::FORBIDDEN);

    let (st_empty_bulk, _) = send_json(
        &router,
        "POST",
        "/api/members/bulk/roles",
        &mod_cookie,
        serde_json::json!({
            "user_ids": [],
            "role_id": "444555666",
            "mode": "add"
        }),
    )
    .await;
    assert_eq!(st_empty_bulk, StatusCode::BAD_REQUEST);

    let (st_bad_mode, _) = send_json(
        &router,
        "POST",
        "/api/members/bulk/roles",
        &mod_cookie,
        serde_json::json!({
            "user_ids": ["111222333"],
            "role_id": "444555666",
            "mode": "toggle"
        }),
    )
    .await;
    assert_eq!(st_bad_mode, StatusCode::BAD_REQUEST);

    let too_many: Vec<String> = (1..=26).map(|n| (1000 + n).to_string()).collect();
    let (st_too_many, _) = send_json(
        &router,
        "POST",
        "/api/members/bulk/roles",
        &mod_cookie,
        serde_json::json!({
            "user_ids": too_many,
            "role_id": "444555666",
            "mode": "add"
        }),
    )
    .await;
    assert_eq!(st_too_many, StatusCode::BAD_REQUEST);

    let (st_offline_bulk, _) = send_json(
        &router,
        "POST",
        "/api/members/bulk/roles",
        &mod_cookie,
        serde_json::json!({
            "user_ids": ["111222333"],
            "role_id": "444555666",
            "mode": "add"
        }),
    )
    .await;
    assert_eq!(st_offline_bulk, StatusCode::SERVICE_UNAVAILABLE);
}
