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
        .clone()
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

    // Record operational/non-disciplinary entries and confirm disciplinary_only=true excludes them
    for op_action in ["approve", "config_updated", "xp_adjust", "sessions_revoked"] {
        wlm_discord_bot::db::moderation::record_action(
            &pool,
            guild_id,
            op_action,
            Some(target_uid),
            None,
            4001,
            "routine operational event",
        )
        .await
        .unwrap();
    }

    let disc_logs = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/moderation/logs?target_user_id={target_uid}&disciplinary_only=true"
                ))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disc_logs.status(), StatusCode::OK);
    let dl_json: serde_json::Value =
        serde_json::from_slice(&disc_logs.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(dl_json["total_count"], 5);
    assert!(
        dl_json["logs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| !matches!(
                l["action"].as_str(),
                Some("approve" | "config_updated" | "xp_adjust" | "sessions_revoked")
            ))
    );

    // Date-only `from=YYYY-MM-DD&to=YYYY-MM-DD` matches pinned timestamps cleanly without
    // ever flaking across a 00:00:00 UTC midnight boundary.
    let pinned_day = "2026-06-15";
    sqlx::query("UPDATE moderation_logs SET created_at = $2 WHERE guild_id = $1")
        .bind(guild_id as i64)
        .bind(format!("{pinned_day}T12:00:00Z"))
        .execute(&pool)
        .await
        .unwrap();
    let today_logs = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/moderation/logs?target_user_id={target_uid}&from={pinned_day}&to={pinned_day}"
                ))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(today_logs.status(), StatusCode::OK);
    let today_json: serde_json::Value =
        serde_json::from_slice(&today_logs.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(today_json["total_count"], 9);

    // Invalid date or reversed range returns 400 Bad Request
    let bad_date = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/moderation/logs?from=not-a-date")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_date.status(), StatusCode::BAD_REQUEST);

    let inverted_range = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/moderation/logs?from=2099-01-02&to=2099-01-01")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inverted_range.status(), StatusCode::BAD_REQUEST);

    // Valid same-second fractional RFC 3339 range returns 200 (not 400!)
    let frac_range = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/moderation/logs?from=2026-05-01T12:00:00.200Z&to=2026-05-01T12:00:00.800Z")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(frac_range.status(), StatusCode::OK);

    // Date-range filtering (`from` in the future excludes current logs)
    let future_logs = router
        .oneshot(
            Request::builder()
                .uri("/api/moderation/logs?from=2099-01-01T00:00:00Z")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(future_logs.status(), StatusCode::OK);
    let fl_range_json: serde_json::Value =
        serde_json::from_slice(&future_logs.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(fl_range_json["total_count"], 0);
}

#[tokio::test]
async fn revoked_staff_access_clears_session_cookie_automatically() {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), "1382491029384756289".into());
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
    // 1. Session with all staff capabilities revoked triggers `staff_access_revoked` + Set-Cookie clear
    let stripped_cookie =
        create_signed_session_cookie(&state, "sess-stripped", 5001, false, false, false).await;
    // 2. Session revoked server-side in SQLite triggers `session_expired` + Set-Cookie clear
    let revoked_cookie =
        create_signed_session_cookie(&state, "sess-db-revoked", 5002, false, true, false).await;
    wlm_discord_bot::db::sessions::revoke_all_user_sessions(&pool, 5002)
        .await
        .unwrap();

    let router = api::build_router(state);

    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header(header::COOKIE, &stripped_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("staff_access_revoked must emit Set-Cookie clearing wlm_session")
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("wlm_session="));
    assert!(set_cookie.contains("Max-Age=0"));
    let body: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["code"], "staff_access_revoked");

    let exp_resp = router
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header(header::COOKIE, &revoked_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exp_resp.status(), StatusCode::UNAUTHORIZED);
    let exp_cookie = exp_resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("session_expired must also emit Set-Cookie clearing wlm_session")
        .to_str()
        .unwrap()
        .to_string();
    assert!(exp_cookie.contains("wlm_session="));
    assert!(exp_cookie.contains("Max-Age=0"));
    let exp_body: serde_json::Value =
        serde_json::from_slice(&exp_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(exp_body["code"], "session_expired");
}

#[tokio::test]
async fn hardening_self_notes_flag_reopen_like_escaping_and_warnings_scope() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_299;
    let mod_uid: u64 = 4101;
    let admin_uid: u64 = 4102;
    let member_uid: u64 = 999_888_777_655;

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
        create_signed_session_cookie(&state, "sess-hard-mod", mod_uid, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-hard-adm", admin_uid, true, true, true).await;
    let router = api::build_router(state);

    // 1. Self-note add is rejected with 403 for non-owner moderators
    let self_note_add = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/members/{mod_uid}/notes"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "content": "Writing note on myself" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_note_add.status(), StatusCode::FORBIDDEN);

    // Admin adds a note about mod_uid; mod_uid cannot see it in their own dossier or delete it
    let seeded_note = wlm_discord_bot::db::notes::add_note(
        &pool,
        guild_id,
        mod_uid,
        admin_uid,
        "Admin",
        "Private HR note about mod",
    )
    .await
    .unwrap();

    let self_dossier = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/members/{mod_uid}"))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_dossier.status(), StatusCode::OK);
    let self_dos_json: serde_json::Value =
        serde_json::from_slice(&self_dossier.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert!(self_dos_json["notes"].as_array().unwrap().is_empty());

    let admin_dossier = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/members/{mod_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_dossier.status(), StatusCode::OK);
    let admin_dos_json: serde_json::Value = serde_json::from_slice(
        &admin_dossier
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(admin_dos_json["notes"].as_array().unwrap().len(), 1);

    let self_note_del = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/members/{mod_uid}/notes/{}", seeded_note.id))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_note_del.status(), StatusCode::FORBIDDEN);

    // 2. Self-reopen on a resolved personal warning is rejected with 403
    let self_warn_id = wlm_discord_bot::db::warnings::add_user_warning(
        &pool,
        guild_id,
        mod_uid,
        None,
        admin_uid,
        "Resolved staff warning",
        wlm_discord_bot::db::warnings::FlagType::Yellow,
    )
    .await
    .unwrap();
    wlm_discord_bot::db::warnings::resolve_warning(&pool, guild_id, self_warn_id, admin_uid, None)
        .await
        .unwrap();
    let self_reopen = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/flags/{self_warn_id}/reopen"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_reopen.status(), StatusCode::FORBIDDEN);

    // 3. LIKE wildcard escaping & explicit invalid scope rejection
    wlm_discord_bot::db::warnings::add_user_warning(
        &pool,
        guild_id,
        member_uid,
        None,
        admin_uid,
        "100% legit_pattern",
        wlm_discord_bot::db::warnings::FlagType::Yellow,
    )
    .await
    .unwrap();
    wlm_discord_bot::db::warnings::add_user_warning(
        &pool,
        guild_id,
        member_uid,
        None,
        admin_uid,
        "completely plain text",
        wlm_discord_bot::db::warnings::FlagType::Yellow,
    )
    .await
    .unwrap();

    let (pct_rows, pct_total) = wlm_discord_bot::db::warnings::list_warnings_filtered(
        &pool,
        guild_id,
        &wlm_discord_bot::db::warnings::WarningFilter {
            search: Some("%"),
            limit: 50,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(pct_total, 1);
    assert_eq!(pct_rows.len(), 1);
    assert!(pct_rows[0].reason.contains("100%"));

    let (bad_scope_rows, bad_scope_total) = wlm_discord_bot::db::warnings::list_warnings_filtered(
        &pool,
        guild_id,
        &wlm_discord_bot::db::warnings::WarningFilter {
            scope: Some("bogus"),
            limit: 50,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(bad_scope_total, 0);
    assert!(bad_scope_rows.is_empty());

    // 4. notes::list_notes clamps negative offset & huge limit safely
    let clamped = wlm_discord_bot::db::notes::list_notes(&pool, guild_id, mod_uid, 999_999, -50)
        .await
        .unwrap();
    assert_eq!(clamped.len(), 1);
}
