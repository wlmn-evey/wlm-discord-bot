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
