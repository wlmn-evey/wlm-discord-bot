mod common;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::busy::{
    ACTIVITY_WINDOW, BusyMode, ChannelBusyLevel, channel_activity_counts, classify_busy_level,
    record_activity_sample, try_claim_busy_notice_slot, try_claim_very_busy_tomato_slot,
    very_busy_tomato_remaining,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::state::AppState;

use common::test_pool;

#[tokio::test]
async fn channel_activity_window_prunes_stale_samples_and_tracks_cooldowns() {
    let pool = test_pool().await;
    let state = AppState::new(
        pool,
        AppConfig::from_map(&HashMap::new()),
        vec![],
        CancellationToken::new(),
    );

    let channel_id = 777_001;
    let t0 = Instant::now();
    // 1 speaker sends 6 messages -> Quiet under Balanced
    for _ in 0..6 {
        record_activity_sample(&state, channel_id, 1001, t0);
    }
    assert_eq!(channel_activity_counts(&state, channel_id, t0), (6, 1));
    assert_eq!(
        classify_busy_level(BusyMode::Balanced, 6, 1),
        ChannelBusyLevel::Quiet
    );

    // Second speaker joins -> Busy under Balanced (7 msgs, 2 speakers)
    record_activity_sample(&state, channel_id, 1002, t0 + Duration::from_secs(5));
    let (msgs, speakers) = channel_activity_counts(&state, channel_id, t0 + Duration::from_secs(5));
    assert_eq!((msgs, speakers), (7, 2));
    assert_eq!(
        classify_busy_level(BusyMode::Balanced, msgs, speakers),
        ChannelBusyLevel::Busy
    );

    // After 61 seconds from t0, original 6 messages expire, leaving only the 2nd speaker's message
    let t_later = t0 + ACTIVITY_WINDOW + Duration::from_secs(1);
    assert_eq!(channel_activity_counts(&state, channel_id, t_later), (1, 1));

    // Per-channel passive toast slot & VeryBusy tomato breather enforce atomic cooldowns
    assert!(try_claim_busy_notice_slot(&state, channel_id));
    assert!(!try_claim_busy_notice_slot(&state, channel_id));

    assert!(very_busy_tomato_remaining(&state, channel_id).is_none());
    assert!(try_claim_very_busy_tomato_slot(&state, channel_id).is_none());
    assert!(very_busy_tomato_remaining(&state, channel_id).is_some_and(|s| s >= 1));
    let rem = try_claim_very_busy_tomato_slot(&state, channel_id);
    assert!(rem.is_some_and(|s| s >= 1));
}

#[tokio::test]
async fn busy_awareness_config_api_persists_validates_and_preserves_fields() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
    env.insert(
        "DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL".into(),
        "true".into(),
    );

    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let router = api::build_router(state);

    // Defaults from GET /api/config before any row is saved
    let get_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_res.status(), StatusCode::OK);
    let get_body = get_res.into_body().collect().await.unwrap().to_bytes();
    let cfg: serde_json::Value = serde_json::from_slice(&get_body).unwrap();
    assert_eq!(cfg["busy_mode"], "balanced");
    assert_eq!(cfg["level_up_overflow_only"], false);
    assert_eq!(cfg["busy_exempt_channel_ids"], serde_json::json!([]));
    assert_eq!(cfg["busy_exempt_category_ids"], serde_json::json!([]));

    // Save custom busy mode, adaptive overflow, and exempt channels/categories
    let put_payload = serde_json::json!({
        "welcome_graduation_threshold": 50,
        "pronoun_regex": "\\([a-zA-Z]+/[a-zA-Z]+\\)",
        "level_up_channel_id": "999111222333",
        "level_up_announcements": true,
        "level_up_overflow_only": true,
        "busy_mode": "strict",
        "busy_exempt_channel_ids": ["444555666777", "111222333444"],
        "busy_exempt_category_ids": ["888999000111"]
    });
    let put_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(put_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_res.status(), StatusCode::OK);
    let put_body = put_res.into_body().collect().await.unwrap().to_bytes();
    let saved: serde_json::Value = serde_json::from_slice(&put_body).unwrap();
    assert_eq!(saved["busy_mode"], "strict");
    assert_eq!(saved["level_up_overflow_only"], true);
    assert_eq!(
        saved["busy_exempt_channel_ids"],
        serde_json::json!(["111222333444", "444555666777"])
    );
    assert_eq!(
        saved["busy_exempt_category_ids"],
        serde_json::json!(["888999000111"])
    );

    // Partial update omitting busy fields preserves previously saved values
    let partial = serde_json::json!({
        "welcome_graduation_threshold": 60,
        "pronoun_regex": "\\([a-zA-Z]+/[a-zA-Z]+\\)",
        "level_up_announcements": true
    });
    let part_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(partial.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(part_res.status(), StatusCode::OK);
    let part_body = part_res.into_body().collect().await.unwrap().to_bytes();
    let preserved: serde_json::Value = serde_json::from_slice(&part_body).unwrap();
    assert_eq!(preserved["busy_mode"], "strict");
    assert_eq!(preserved["level_up_overflow_only"], true);
    assert_eq!(
        preserved["busy_exempt_channel_ids"],
        serde_json::json!(["111222333444", "444555666777"])
    );

    // Invalid busy_mode rejected with 400
    let bad_mode = serde_json::json!({
        "welcome_graduation_threshold": 50,
        "pronoun_regex": "\\([a-zA-Z]+/[a-zA-Z]+\\)",
        "busy_mode": "turbo"
    });
    let bad_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bad_mode.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_res.status(), StatusCode::BAD_REQUEST);

    // Invalid exempt channel snowflake rejected with 400
    let bad_ch = serde_json::json!({
        "welcome_graduation_threshold": 50,
        "pronoun_regex": "\\([a-zA-Z]+/[a-zA-Z]+\\)",
        "busy_exempt_channel_ids": ["not-a-snowflake"]
    });
    let bad_ch_res = router
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bad_ch.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_ch_res.status(), StatusCode::BAD_REQUEST);
}
