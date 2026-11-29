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

#[tokio::test]
async fn flags_warnings_crud_filtering_dossier_and_notes_api() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let target_uid: u64 = 999_888_777_666;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-crud-mod", 4001, false, true, false).await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-crud-ww", 4002, false, false, true).await;
    let router = api::build_router(state);

    // Welcome Wagon is forbidden on moderation CRUD & dossier
    for (method, uri) in [
        ("POST", "/api/warnings"),
        ("GET", "/api/members/999888777666"),
        ("POST", "/api/members/999888777666/notes"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::COOKIE, &ww_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    // Self-warning via API is rejected with 403
    let self_warn = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/warnings")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "user_id": "4001",
                        "severity": "yellow",
                        "reason": "Testing self warn",
                        "dm_user": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_warn.status(), StatusCode::FORBIDDEN);

    // Create warning via POST /api/warnings
    let create_warn = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/warnings")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "user_id": target_uid.to_string(),
                        "severity": "red",
                        "reason": "Repeated spam links",
                        "dm_user": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_warn.status(), StatusCode::OK);
    let cw_json: serde_json::Value =
        serde_json::from_slice(&create_warn.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let warn_id = cw_json["id"].as_i64().unwrap();
    assert_eq!(cw_json["active_user_warnings"], 1);

    // Resolve with resolution_note -> 200; resolving again -> 409 Conflict
    let resolve_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/flags/{warn_id}/resolve"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "resolution_note": "Member acknowledged rules" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resolve_ok.status(), StatusCode::OK);

    let resolve_dup = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/flags/{warn_id}/resolve"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resolve_dup.status(), StatusCode::CONFLICT);

    // Filter resolved flags with search query
    let filtered = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/flags?status=resolved&severity=red&scope=user&q=spam")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(filtered.status(), StatusCode::OK);
    let fl_json: serde_json::Value =
        serde_json::from_slice(&filtered.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(fl_json["total_count"], 1);
    assert_eq!(
        fl_json["warnings"][0]["resolution_note"],
        "Member acknowledged rules"
    );

    // Add + list via dossier + delete staff note
    let add_note = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/members/{target_uid}/notes"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "content": "Checked in via DM, all good now" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_note.status(), StatusCode::CREATED);
    let note_json: serde_json::Value =
        serde_json::from_slice(&add_note.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let note_id = note_json["id"].as_i64().unwrap();

    let dossier = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/members/{target_uid}"))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dossier.status(), StatusCode::OK);
    let dos_json: serde_json::Value =
        serde_json::from_slice(&dossier.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(dos_json["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(dos_json["notes"].as_array().unwrap().len(), 1);
    assert!(!dos_json["recent_mod_logs"].as_array().unwrap().is_empty());

    // Wrong user_id on note delete -> 404; right user_id -> 200
    let wrong_del = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/members/123456789/notes/{note_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_del.status(), StatusCode::NOT_FOUND);

    let ok_del_note = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/members/{target_uid}/notes/{note_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_del_note.status(), StatusCode::OK);

    // Soft-delete warning -> 200, second delete -> 404
    let del_warn = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/flags/{warn_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_warn.status(), StatusCode::OK);

    let del_warn_again = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/flags/{warn_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_warn_again.status(), StatusCode::NOT_FOUND);

    // Filtered moderation logs expose available_actions & total_count
    let mod_logs = router
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/moderation/logs?target_user_id={target_uid}&action=warn_red"
                ))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_logs.status(), StatusCode::OK);
    let ml_json: serde_json::Value =
        serde_json::from_slice(&mod_logs.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ml_json["total_count"], 1);
    assert!(
        ml_json["available_actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "warn_red")
    );
}
