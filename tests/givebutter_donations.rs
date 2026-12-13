mod common;

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::extract::Query;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    AbortOnDrop, TempPathGuard, create_signed_member_session_cookie, create_signed_session_cookie,
    test_pool,
};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::donations::{
    UpsertDonationRecordInput, hash_donor_email, hmac_sha256_hex, mask_email, normalize_email,
    upsert_donation_record,
};
use wlm_discord_bot::state::AppState;

const GUILD_ID: u64 = 999_000_000_000_000_001;
const ADMIN_ID: u64 = 999_000_000_000_000_101;
const MOD_ID: u64 = 999_000_000_000_000_102;
const MEMBER_A: u64 = 999_000_000_000_000_201;
const MEMBER_B: u64 = 999_000_000_000_000_202;
const HASH_SECRET: &str = "test-donation-claim-hash-secret-0123456789abcdef";
const WEBHOOK_SECRET: &str = "whsec_test_givebutter_signing_secret_987654321";

async fn test_state_with_overrides(extra: HashMap<String, String>) -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "donations-test-session-secret-0123456789abcdef".into(),
    );
    env.insert("DONATION_CLAIM_HASH_SECRET".into(), HASH_SECRET.into());
    env.insert("GIVEBUTTER_WEBHOOK_SECRET".into(), WEBHOOK_SECRET.into());
    env.extend(extra);
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(j) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(j.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn send_webhook(
    app: &Router,
    raw_body: &str,
    signature_header: Option<&str>,
) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/api/webhooks/givebutter")
        .header(header::CONTENT_TYPE, "application/json");
    // Notice: intentionally NO `x-requested-with` header (server-to-server webhook).
    if let Some(sig) = signature_header {
        builder = builder.header("Signature", sig);
    }
    let req = builder.body(Body::from(raw_body.to_string())).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn givebutter_webhook_signature_verification_idempotency_and_refund_auto_revocation() {
    let state = test_state_with_overrides(HashMap::new()).await;
    let app = build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-gb-admin-1", ADMIN_ID, true, true, true).await;

    let tx_body = json!({
        "id": "evt_tx_1001",
        "event": "transaction.succeeded",
        "data": {
            "id": "tx_1001",
            "amount": 50.0,
            "currency": "USD",
            "status": "succeeded",
            "is_recurring": false,
            "campaign_code": "wlmn",
            "created_at": "2026-12-01T15:00:00Z",
            "contact": { "email": "Donor.One@Example.COM" }
        }
    })
    .to_string();

    // 1. Missing or invalid signature is rejected (401) and NEVER floods PostgreSQL.
    let (st_missing, _) = send_webhook(&app, &tx_body, None).await;
    assert_eq!(st_missing, StatusCode::UNAUTHORIZED);

    let (st_bad, _) = send_webhook(&app, &tx_body, Some("not-the-signing-secret")).await;
    assert_eq!(st_bad, StatusCode::UNAUTHORIZED);

    // A body HMAC is not Givebutter's scheme (it sends the raw signing secret), so it is rejected.
    let body_hmac = hmac_sha256_hex(WEBHOOK_SECRET.as_bytes(), tx_body.as_bytes());
    let (st_hmac, _) = send_webhook(&app, &tx_body, Some(&format!("sha256={body_hmac}"))).await;
    assert_eq!(st_hmac, StatusCode::UNAUTHORIZED);

    // Confirm ZERO invalid_signature rows were inserted into PostgreSQL (anti-DB-DoS).
    let (invalid_db_rows,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM donation_webhook_events WHERE status = 'invalid_signature'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(invalid_db_rows, 0);

    // In-memory invalid-signature counter is still surfaced in admin overview metrics.
    let (st_ov, body_ov) = send_req(
        &app,
        Method::GET,
        "/api/admin/donations/overview",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_ov, StatusCode::OK);
    let ov_json: Value = serde_json::from_str(&body_ov).unwrap();
    assert_eq!(ov_json["stats"]["failed_webhooks_24h"], 3);

    // 2. The raw signing secret in the `Signature` header succeeds without browser CSRF headers.
    let sig = WEBHOOK_SECRET.to_string();
    let (st_ok, body_ok) = send_webhook(&app, &tx_body, Some(&sig)).await;
    assert_eq!(st_ok, StatusCode::OK, "body={body_ok}");
    let json_ok: Value = serde_json::from_str(&body_ok).unwrap();
    assert_eq!(json_ok["status"], "processed");

    // 3. Replaying the exact same event is idempotently deduplicated.
    let (st_dup, body_dup) = send_webhook(&app, &tx_body, Some(&sig)).await;
    assert_eq!(st_dup, StatusCode::OK);
    let json_dup: Value = serde_json::from_str(&body_dup).unwrap();
    assert_eq!(json_dup["status"], "duplicate");

    // 4. Unsupported event type is gracefully ignored.
    let ignored_body = json!({
        "id": "evt_contact_1",
        "event": "contact.updated",
        "data": { "id": "c_1" }
    })
    .to_string();
    let ignored_sig = WEBHOOK_SECRET.to_string();
    let (st_ign, body_ign) = send_webhook(&app, &ignored_body, Some(&ignored_sig)).await;
    assert_eq!(st_ign, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body_ign).unwrap()["status"],
        "ignored"
    );

    // 5. Verify plaintext donor email is NEVER stored anywhere in donation_records.
    let (plain_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM donation_records WHERE masked_email ILIKE '%donor.one%' OR donor_email_hash ILIKE '%donor.one%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(plain_count, 0);

    // 6. Link and verify MEMBER_A to Donor.One@Example.COM.
    let (st_link, body_link) = send_req(
        &app,
        Method::POST,
        "/api/admin/donations/links",
        Some(&admin_cookie),
        Some(json!({
            "member_id": MEMBER_A.to_string(),
            "donor_email": "donor.one@example.com",
            "auto_verify": true
        })),
    )
    .await;
    assert_eq!(st_link, StatusCode::CREATED, "body={body_link}");
    let link_id = serde_json::from_str::<Value>(&body_link).unwrap()["link"]["id"]
        .as_i64()
        .unwrap();

    // 7. Send a second donation for the same donor, then refund ONLY the first -> link stays verified!
    let tx2_body = json!({
        "id": "evt_tx_1002",
        "event": "transaction.succeeded",
        "data": {
            "id": "tx_1002",
            "amount": 25.0,
            "currency": "USD",
            "status": "succeeded",
            "contact": { "email": "donor.one@example.com" }
        }
    })
    .to_string();
    let sig2 = WEBHOOK_SECRET.to_string();
    let (st_tx2, _) = send_webhook(&app, &tx2_body, Some(&sig2)).await;
    assert_eq!(st_tx2, StatusCode::OK);

    let ref1_body = json!({
        "id": "evt_ref_1001",
        "event": "refund.created",
        "data": {
            "id": "ref_1001",
            "transaction_id": "tx_1001",
            "amount": 50.0,
            "transaction": { "id": "tx_1001", "amount": 50.0, "email": "donor.one@example.com" }
        }
    })
    .to_string();
    let ref1_sig = WEBHOOK_SECRET.to_string();
    let (st_ref1, _) = send_webhook(&app, &ref1_body, Some(&ref1_sig)).await;
    assert_eq!(st_ref1, StatusCode::OK);

    let link_after_first_refund = db::donations::get_link_by_id(&state.pool, GUILD_ID, link_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        link_after_first_refund.status, "verified",
        "member still has tx_1002 active so link must remain verified"
    );

    // 8. Refund the second donation too -> link is now auto-revoked!
    let ref2_body = json!({
        "id": "evt_ref_1002",
        "event": "refund.created",
        "data": {
            "id": "ref_1002",
            "transaction_id": "tx_1002",
            "amount": 25.0,
            "transaction": { "id": "tx_1002", "amount": 25.0, "email": "donor.one@example.com" }
        }
    })
    .to_string();
    let ref2_sig = WEBHOOK_SECRET.to_string();
    let (st_ref2, _) = send_webhook(&app, &ref2_body, Some(&ref2_sig)).await;
    assert_eq!(st_ref2, StatusCode::OK);

    let link_after_all_refunded = db::donations::get_link_by_id(&state.pool, GUILD_ID, link_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link_after_all_refunded.status, "revoked");
    assert!(
        link_after_all_refunded
            .revocation_reason
            .as_deref()
            .unwrap_or("")
            .contains("refund")
    );
}

#[tokio::test]
async fn self_service_oauth_claim_flow_via_mock_resend_and_replay_protection() {
    // Spin up a local mock Resend server delivering captured 6-digit codes over an mpsc channel.
    let (email_tx, mut email_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let mock_resend = Router::new().route(
        "/emails",
        post(move |Json(payload): Json<Value>| {
            let tx = email_tx.clone();
            async move {
                let _ = tx.send(payload);
                (StatusCode::OK, Json(json!({ "id": "re_mock_1" })))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let _mock_server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_resend).await;
    }));

    let mut extra = HashMap::new();
    extra.insert("RESEND_API_KEY".into(), "re_test_key".into());
    extra.insert("RESEND_API_BASE_URL".into(), format!("http://{mock_addr}"));
    extra.insert(
        "DONATION_EMAIL_FROM".into(),
        "WLMN <donations@wlmn.org>".into(),
    );

    let mut state = test_state_with_overrides(extra).await;
    // Bypass any ambient HTTP_PROXY when talking to the in-process 127.0.0.1 mock Resend server.
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let app = build_router(state.clone());

    // Seed a qualifying donation record for alice@example.org.
    let norm = normalize_email("alice@example.org").unwrap();
    let hash = hash_donor_email(&norm, HASH_SECRET).unwrap();
    upsert_donation_record(
        &state.pool,
        &UpsertDonationRecordInput {
            guild_id: GUILD_ID,
            provider: "givebutter".into(),
            external_transaction_id: "tx_self_1".into(),
            donor_email_hash: Some(hash.clone()),
            masked_email: Some(mask_email(&norm)),
            amount_cents: 1500,
            refunded_cents: 0,
            currency: "USD".into(),
            status: "succeeded".into(),
            is_recurring: false,
            campaign_code: Some("wlmn".into()),
            donated_at: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            refunded_at: None,
            source: "webhook".into(),
        },
    )
    .await
    .unwrap();

    let member_a_cookie =
        create_signed_member_session_cookie(&state, "sess-member-a", MEMBER_A, true).await;
    let member_b_cookie =
        create_signed_member_session_cookie(&state, "sess-member-b", MEMBER_B, true).await;

    // 1. Check member status endpoint.
    let (st_status, body_status) = send_req(
        &app,
        Method::GET,
        "/api/member/donations/status",
        Some(&member_a_cookie),
        None,
    )
    .await;
    assert_eq!(st_status, StatusCode::OK, "body={body_status}");
    let status_json: Value = serde_json::from_str(&body_status).unwrap();
    assert_eq!(status_json["claim_ready"], true);
    assert_eq!(status_json["has_supporter_link"], false);

    // 2. Non-matching email returns generic 202 and sends ZERO emails (no enumeration!).
    let (st_nomatch, body_nomatch) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/request",
        Some(&member_a_cookie),
        Some(json!({ "email": "nobody@example.org" })),
    )
    .await;
    assert_eq!(st_nomatch, StatusCode::ACCEPTED);
    assert_eq!(
        serde_json::from_str::<Value>(&body_nomatch).unwrap()["accepted"],
        true
    );
    tokio::task::yield_now().await;
    assert!(
        email_rx.try_recv().is_err(),
        "non-matching email must not trigger any outbound Resend request"
    );

    // 3. Matching email returns identical 202 and sends a 6-digit code asynchronously via mock Resend.
    let (st_req, _) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/request",
        Some(&member_a_cookie),
        Some(json!({ "email": "ALICE@Example.ORG" })),
    )
    .await;
    assert_eq!(st_req, StatusCode::ACCEPTED);

    let first_email = tokio::time::timeout(std::time::Duration::from_secs(5), email_rx.recv())
        .await
        .expect("timed out waiting for mock Resend verification email")
        .expect("mock Resend email channel closed");
    let text_body = first_email["text"].as_str().unwrap();
    let code_regex = regex::Regex::new(r"verification code is: (\d{6})").unwrap();
    let code = code_regex
        .captures(text_body)
        .expect("6-digit verification code in email text")
        .get(1)
        .unwrap()
        .as_str()
        .to_string();

    // 4. Wrong code fails (400).
    let wrong_code = if code == "000000" { "111111" } else { "000000" };
    let (st_wrong, _) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/verify",
        Some(&member_a_cookie),
        Some(json!({ "email": "alice@example.org", "code": wrong_code })),
    )
    .await;
    assert_eq!(st_wrong, StatusCode::BAD_REQUEST);

    // 5. Correct code succeeds and creates a verified self-service donor link!
    let (st_ver, body_ver) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/verify",
        Some(&member_a_cookie),
        Some(json!({ "email": "alice@example.org", "code": code })),
    )
    .await;
    assert_eq!(st_ver, StatusCode::OK, "body={body_ver}");
    let ver_json: Value = serde_json::from_str(&body_ver).unwrap();
    assert_eq!(ver_json["verified"], true);
    assert_eq!(ver_json["masked_email"], "a***e@e***.org");
    let link_id = ver_json["link_id"].as_i64().unwrap();

    // 6. Replaying the same code fails (400).
    let (st_replay, _) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/verify",
        Some(&member_a_cookie),
        Some(json!({ "email": "alice@example.org", "code": code })),
    )
    .await;
    assert_eq!(st_replay, StatusCode::BAD_REQUEST);

    // 7. A second Discord member claiming the same email is rejected with 409 Conflict!
    let (st_req_b, _) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/request",
        Some(&member_b_cookie),
        Some(json!({ "email": "alice@example.org" })),
    )
    .await;
    assert_eq!(st_req_b, StatusCode::ACCEPTED);
    let second_email = tokio::time::timeout(std::time::Duration::from_secs(5), email_rx.recv())
        .await
        .expect("timed out waiting for second mock Resend verification email")
        .expect("mock Resend email channel closed");
    let code_b = code_regex
        .captures(second_email["text"].as_str().unwrap())
        .unwrap()
        .get(1)
        .unwrap()
        .as_str()
        .to_string();

    let (st_conflict, _) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/verify",
        Some(&member_b_cookie),
        Some(json!({ "email": "alice@example.org", "code": code_b })),
    )
    .await;
    assert_eq!(st_conflict, StatusCode::CONFLICT);

    // 8. Member B cannot delete Member A's link; Member A can unlink their own link.
    let (st_forbid_del, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/member/donations/links/{link_id}"),
        Some(&member_b_cookie),
        None,
    )
    .await;
    assert_eq!(st_forbid_del, StatusCode::FORBIDDEN);

    let (st_unlink, body_unlink) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/member/donations/links/{link_id}"),
        Some(&member_a_cookie),
        None,
    )
    .await;
    assert_eq!(st_unlink, StatusCode::OK, "body={body_unlink}");
    assert!(
        !db::donations::member_has_active_verified_link(&state.pool, GUILD_ID, MEMBER_A)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn givebutter_reconciliation_sync_and_refund_revocation_against_mock_api() {
    let mock_gb = Router::new().route(
        "/transactions",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            let page = params.get("page").map(String::as_str).unwrap_or("1");
            if page == "1" {
                Json(json!({
                    "data": [
                        {
                            "id": "gb_tx_1",
                            "amount": 40.0,
                            "currency": "USD",
                            "status": "succeeded",
                            "is_recurring": true,
                            "campaign_code": "wlmn",
                            "created_at": "2026-11-28T10:00:00Z",
                            "contact": { "email": "steady@example.com" }
                        }
                    ],
                    "links": { "next": "http://mock/transactions?page=2" },
                    "meta": { "current_page": 1, "last_page": 2 }
                }))
            } else {
                Json(json!({
                    "data": [
                        {
                            "id": "gb_tx_2",
                            "amount": 20.0,
                            "currency": "USD",
                            "status": "refunded",
                            "refunded": true,
                            "created_at": "2026-11-29T10:00:00Z",
                            "contact": { "email": "refunded@example.com" }
                        }
                    ],
                    "links": { "next": null },
                    "meta": { "current_page": 2, "last_page": 2 }
                }))
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let _mock_server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_gb).await;
    }));

    let mut extra = HashMap::new();
    extra.insert("GIVEBUTTER_API_KEY".into(), "gb_test_api_key".into());
    extra.insert(
        "GIVEBUTTER_API_BASE_URL".into(),
        format!("http://{mock_addr}"),
    );

    let mut state = test_state_with_overrides(extra).await;
    // Bypass any ambient HTTP_PROXY when talking to the in-process 127.0.0.1 mock Resend server.
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let app = build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-gb-reconcile", ADMIN_ID, true, true, true).await;

    // Pre-create a verified link for refunded@example.com to verify sync auto-revokes it.
    let res = db::donations::create_or_reactivate_admin_link(
        &state.pool,
        GUILD_ID,
        MEMBER_B,
        "refunded@example.com",
        ADMIN_ID,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap();
    assert_eq!(res.link.status, "verified");

    // Trigger manual reconciliation via admin API.
    let (st_run, body_run) = send_req(
        &app,
        Method::POST,
        "/api/admin/donations/reconciliation/run",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_run, StatusCode::OK, "body={body_run}");
    let run_json: Value = serde_json::from_str(&body_run).unwrap();
    assert_eq!(run_json["provider_count"], 2);
    assert_eq!(run_json["ledger_count"], 2);
    assert_eq!(run_json["records_upserted"], 2);
    assert_eq!(run_json["refunds_processed"], 1);

    // Refunded member's verified link should now be revoked.
    let updated_link = db::donations::get_link_by_id(&state.pool, GUILD_ID, res.link.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated_link.status, "revoked");

    // Reconciliation history endpoint returns masked records with zero email hashes leaked.
    let (st_hist, body_hist) = send_req(
        &app,
        Method::GET,
        "/api/admin/donations/reconciliation",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_hist, StatusCode::OK);
    assert!(!body_hist.contains("steady@example.com"));
    assert!(!body_hist.contains("donor_email_hash"));
    assert!(body_hist.contains("s***y@e***.com"));
}

#[tokio::test]
async fn admin_donor_links_crud_settings_validation_and_rbac() {
    let state = test_state_with_overrides(HashMap::new()).await;
    let app = build_router(state.clone());

    let admin_cookie =
        create_signed_session_cookie(&state, "sess-don-admin", ADMIN_ID, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-don-mod", MOD_ID, false, true, false).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-don-mem", MEMBER_A, true).await;

    // 1. RBAC: non-admin moderator and regular member are rejected (403).
    let (st_mod, _) = send_req(
        &app,
        Method::GET,
        "/api/admin/donations/overview",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st_mod, StatusCode::FORBIDDEN);

    let (st_mem, _) = send_req(
        &app,
        Method::GET,
        "/api/admin/donations/links",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(st_mem, StatusCode::FORBIDDEN);

    // 2. Settings validation rejects insecure http:// donation URL.
    let (st_bad_cfg, _) = send_req(
        &app,
        Method::PUT,
        "/api/admin/donations/settings",
        Some(&admin_cookie),
        Some(json!({
            "donation_url": "http://insecure.example.com",
            "supporter_role_id": null,
            "alert_channel_id": null,
            "self_service_claim_enabled": true,
            "auto_revoke_on_refund": true,
            "send_confirmation_dm": true,
            "code_ttl_minutes": 15,
            "max_verify_attempts": 5
        })),
    )
    .await;
    assert_eq!(st_bad_cfg, StatusCode::BAD_REQUEST);

    // 3. Reserved supporter_role_id (@everyone) is rejected with 400, and changing to a new
    // supporter_role_id while Discord is offline fails closed with 503.
    let (st_everyone, _) = send_req(
        &app,
        Method::PUT,
        "/api/admin/donations/settings",
        Some(&admin_cookie),
        Some(json!({
            "donation_url": "https://givebutter.com/wlmn-2026",
            "supporter_role_id": GUILD_ID.to_string(),
            "alert_channel_id": null,
            "self_service_claim_enabled": true,
            "auto_revoke_on_refund": true,
            "send_confirmation_dm": false,
            "code_ttl_minutes": 20,
            "max_verify_attempts": 4
        })),
    )
    .await;
    assert_eq!(st_everyone, StatusCode::BAD_REQUEST);

    let (st_offline_role, _) = send_req(
        &app,
        Method::PUT,
        "/api/admin/donations/settings",
        Some(&admin_cookie),
        Some(json!({
            "donation_url": "https://givebutter.com/wlmn-2026",
            "supporter_role_id": "999000000000000777",
            "alert_channel_id": "999000000000000888",
            "self_service_claim_enabled": true,
            "auto_revoke_on_refund": true,
            "send_confirmation_dm": false,
            "code_ttl_minutes": 20,
            "max_verify_attempts": 4
        })),
    )
    .await;
    assert_eq!(st_offline_role, StatusCode::SERVICE_UNAVAILABLE);

    // Valid settings update without changing supporter_role_id offline persists cleanly.
    let (st_good_cfg, body_cfg) = send_req(
        &app,
        Method::PUT,
        "/api/admin/donations/settings",
        Some(&admin_cookie),
        Some(json!({
            "donation_url": "https://givebutter.com/wlmn-2026",
            "supporter_role_id": null,
            "alert_channel_id": "999000000000000888",
            "self_service_claim_enabled": true,
            "auto_revoke_on_refund": true,
            "send_confirmation_dm": false,
            "code_ttl_minutes": 20,
            "max_verify_attempts": 4
        })),
    )
    .await;
    assert_eq!(st_good_cfg, StatusCode::OK, "body={body_cfg}");
    let cfg_json: Value = serde_json::from_str(&body_cfg).unwrap();
    assert_eq!(cfg_json["donation_url"], "https://givebutter.com/wlmn-2026");
    assert!(cfg_json["supporter_role_id"].is_null());

    // 4. Create pending link -> list pending -> verify by ID -> revoke by ID (zero plaintext email needed!).
    let (st_create, body_create) = send_req(
        &app,
        Method::POST,
        "/api/admin/donations/links",
        Some(&admin_cookie),
        Some(json!({
            "member_id": MEMBER_A.to_string(),
            "donor_email": "pending.supporter@example.com",
            "auto_verify": false
        })),
    )
    .await;
    assert_eq!(st_create, StatusCode::CREATED, "body={body_create}");
    let created_json: Value = serde_json::from_str(&body_create).unwrap();
    let link_id = created_json["link"]["id"].as_i64().unwrap();
    assert_eq!(created_json["link"]["status"], "pending");
    assert_eq!(created_json["link"]["masked_email"], "p***r@e***.com");

    let (st_list, body_list) = send_req(
        &app,
        Method::GET,
        "/api/admin/donations/links?status=pending",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    let list_json: Value = serde_json::from_str(&body_list).unwrap();
    assert_eq!(list_json["total"], 1);
    assert!(!body_list.contains("donor_email_hash"));

    let (st_ver, body_ver) = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/donations/links/{link_id}/verify"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_ver, StatusCode::OK, "body={body_ver}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_ver).unwrap()["link"]["status"],
        "verified"
    );

    let (st_rev, body_rev) = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/donations/links/{link_id}/revoke"),
        Some(&admin_cookie),
        Some(json!({ "reason": "Chargeback confirmed" })),
    )
    .await;
    assert_eq!(st_rev, StatusCode::OK, "body={body_rev}");
    let rev_json: Value = serde_json::from_str(&body_rev).unwrap();
    assert_eq!(rev_json["link"]["status"], "revoked");
    assert_eq!(
        rev_json["link"]["revocation_reason"],
        "Chargeback confirmed"
    );
}

#[tokio::test]
async fn donations_gdpr_export_erasure_retention_and_backup_isolation() {
    let state = test_state_with_overrides(HashMap::new()).await;

    let created = db::donations::create_or_reactivate_admin_link(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        "privacy.donor@example.com",
        ADMIN_ID,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap();

    // Seed an old challenge (>90d) for retention + a recent challenge for erasure/backup tests.
    let ch = db::donations::create_claim_challenge(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        &created.link.donor_email_hash,
        &created.link.masked_email,
        &"a".repeat(64),
        &"b".repeat(64),
        15,
        5,
    )
    .await
    .unwrap();
    db::donations::append_claim_audit_event(
        &state.pool,
        GUILD_ID,
        Some(ch.id),
        Some(MEMBER_A),
        "claim.request.code_sent",
        Some(&created.link.donor_email_hash),
        json!({}),
    )
    .await
    .unwrap();

    // 1. GDPR Export includes masked donor link and omits internal email hash.
    let export = db::privacy::export_member_data(&state.pool, MEMBER_A)
        .await
        .unwrap();
    let exported_links = export.sections["donor_links"].as_array().unwrap();
    assert_eq!(exported_links.len(), 1);
    assert_eq!(exported_links[0]["masked_email"], "p***r@e***.com");
    assert!(exported_links[0].get("donor_email_hash").is_none());

    // 2. Logical JSON backup includes donor_member_links but excludes transient donation_claim_challenges.
    let backup_guard = TempPathGuard(std::env::temp_dir().join(format!(
        "wlm_donations_backup_test_{}_{}.json",
        std::process::id(),
        rand::random::<u32>()
    )));
    db::create_online_backup(&state.pool, backup_guard.path())
        .await
        .unwrap();
    let backup_raw = tokio::fs::read_to_string(backup_guard.path())
        .await
        .unwrap();
    drop(backup_guard);
    let backup_json: Value = serde_json::from_str(&backup_raw).unwrap();
    assert!(backup_json["tables"].get("donor_member_links").is_some());
    assert!(backup_json["tables"].get("donation_records").is_some());
    assert!(
        backup_json["tables"]
            .get("donation_claim_challenges")
            .is_none(),
        "transient auth challenges must be excluded from logical backups"
    );

    // 3. GDPR Erasure preview + execution hard-deletes links & challenges and anonymizes audit trail.
    let preview = db::privacy::preview_member_erasure(&state.pool, MEMBER_A)
        .await
        .unwrap();
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "donor_member_links" && s.row_count == 1)
    );
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "donation_claim_challenges" && s.row_count == 1)
    );

    let erased = db::privacy::execute_member_erasure(&state.pool, MEMBER_A)
        .await
        .unwrap();
    assert!(
        erased
            .steps
            .iter()
            .any(|s| s.category == "donor_member_links" && s.row_count == 1)
    );
    assert!(
        db::donations::list_links_for_member(&state.pool, GUILD_ID, MEMBER_A)
            .await
            .unwrap()
            .is_empty()
    );
    let (audit_with_member,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM donation_claim_audit_events WHERE member_id = $1")
            .bind(MEMBER_A as i64)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(audit_with_member, 0);

    // 4. Retention sweep prunes challenges older than 90 days.
    let old_ts = (Utc::now() - Duration::days(95))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let aged = db::donations::create_claim_challenge(
        &state.pool,
        GUILD_ID,
        MEMBER_B,
        &created.link.donor_email_hash,
        &created.link.masked_email,
        &"c".repeat(64),
        &"d".repeat(64),
        15,
        5,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE donation_claim_challenges SET created_at = $2 WHERE id = $1")
        .bind(aged.id)
        .bind(&old_ts)
        .execute(&state.pool)
        .await
        .unwrap();

    let retention = db::privacy::run_retention_cleanup(&state.pool, GUILD_ID, HASH_SECRET)
        .await
        .unwrap();
    assert_eq!(retention.donation_challenges_pruned, 1);
}

#[tokio::test]
async fn givebutter_failed_webhook_retry_partial_refund_unknown_status_snowflake_and_sql_search() {
    let state = test_state_with_overrides(HashMap::new()).await;
    let app = build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-gb-hardening", ADMIN_ID, true, true, true).await;

    // 1. Seed a previously 'failed' webhook row and verify retry reclaims and processes it cleanly!
    sqlx::query(
        r#"
        INSERT INTO donation_webhook_events (
            guild_id, provider, idempotency_key, event_type, status, detail_json
        )
        VALUES ($1, 'givebutter', 'givebutter:evt_retry_1', 'transaction.succeeded', 'failed', '{"reason":"transient"}')
        "#,
    )
    .bind(GUILD_ID as i64)
    .execute(&state.pool)
    .await
    .unwrap();

    let retry_body = json!({
        "id": "evt_retry_1",
        "event": "transaction.succeeded",
        "data": {
            "id": "tx_retry_1",
            "amount": 50.0,
            "currency": "USD",
            "status": "succeeded",
            "contact": { "email": "retry.donor@example.com" }
        }
    })
    .to_string();
    let (st_retry, body_retry) = send_webhook(&app, &retry_body, Some(WEBHOOK_SECRET)).await;
    assert_eq!(st_retry, StatusCode::OK, "body={body_retry}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_retry).unwrap()["status"],
        "processed",
        "failed webhook must be reclaimed on retry rather than dropped as duplicate"
    );

    // Link MEMBER_A to retry.donor@example.com and verify
    let link = db::donations::create_or_reactivate_admin_link(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        "retry.donor@example.com",
        ADMIN_ID,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap();

    // 2. Partial refund.created WITHOUT nested transaction preserves original $50 amount
    // and keeps status as partially_refunded (NOT misclassified as full refund!).
    let partial_ref_body = json!({
        "id": "evt_part_ref_1",
        "event": "refund.created",
        "data": {
            "id": "ref_part_1",
            "transaction_id": "tx_retry_1",
            "amount": 10.0,
            "contact": { "email": "retry.donor@example.com" }
        }
    })
    .to_string();
    let (st_part, _) = send_webhook(&app, &partial_ref_body, Some(WEBHOOK_SECRET)).await;
    assert_eq!(st_part, StatusCode::OK);

    let (amt, ref_c, status): (i64, i64, String) = sqlx::query_as(
        "SELECT amount_cents, refunded_cents, status FROM donation_records WHERE external_transaction_id = 'tx_retry_1'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(amt, 5000);
    assert_eq!(ref_c, 1000);
    assert_eq!(status, "partially_refunded");

    let link_still_verified = db::donations::get_link_by_id(&state.pool, GUILD_ID, link.link.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link_still_verified.status, "verified");

    // Simulate loss of the final acknowledgement after the ledger committed the $10 refund.
    sqlx::query("UPDATE donation_webhook_events SET status='processing', processed_at=NULL,
                 received_at='2000-01-01T00:00:00Z' WHERE idempotency_key='givebutter:evt_part_ref_1'")
        .execute(&state.pool).await.unwrap();
    let (status, body) = send_webhook(&app, &partial_ref_body, Some(WEBHOOK_SECRET)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let refunded: i64 = sqlx::query_scalar(
        "SELECT refunded_cents FROM donation_records WHERE guild_id=$1 AND external_transaction_id='tx_retry_1'",
    ).bind(GUILD_ID as i64).fetch_one(&state.pool).await.unwrap();
    assert_eq!(
        refunded, 1000,
        "a retried delta must not change the balance"
    );

    // A refund interrupted before the migration has no per-event commit marker.
    let event_id: i64 = sqlx::query_scalar(
        "UPDATE donation_webhook_events SET ledger_applied=NULL, status='failed'
         WHERE idempotency_key='givebutter:evt_part_ref_1' RETURNING id",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let (status, _) = send_webhook(&app, &partial_ref_body, Some(WEBHOOK_SECRET)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let snapshot = UpsertDonationRecordInput {
        guild_id: GUILD_ID,
        provider: "givebutter".into(),
        external_transaction_id: "tx_retry_1".into(),
        donor_email_hash: Some(hash_donor_email("retry.donor@example.com", HASH_SECRET).unwrap()),
        masked_email: None,
        amount_cents: 5000,
        refunded_cents: 1000,
        currency: "USD".into(),
        status: "partially_refunded".into(),
        is_recurring: false,
        campaign_code: None,
        donated_at: "2026-12-01T00:00:00Z".into(),
        refunded_at: None,
        source: "reconciliation".into(),
    };
    let incomplete_snapshot = UpsertDonationRecordInput {
        refunded_cents: 0,
        status: "pending".into(),
        ..snapshot.clone()
    };
    db::donations::records::upsert_donation_records_batch(&state.pool, &[incomplete_snapshot])
        .await
        .unwrap();
    let uncertain: Option<bool> =
        sqlx::query_scalar("SELECT ledger_applied FROM donation_webhook_events WHERE id=$1")
            .bind(event_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(
        uncertain, None,
        "an absent refund total cannot settle a historical delta"
    );
    db::donations::records::upsert_donation_records_batch(&state.pool, &[snapshot])
        .await
        .unwrap();
    db::donations::update_webhook_event_status(&state.pool, event_id, "failed", "{}")
        .await
        .unwrap();
    let (status, body) = send_webhook(&app, &partial_ref_body, Some(WEBHOOK_SECRET)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["status"],
        "duplicate"
    );
    let (marker, refunded): (bool, i64) = sqlx::query_as(
        "SELECT e.ledger_applied, d.refunded_cents FROM donation_webhook_events e
         JOIN donation_records d USING (guild_id, provider, external_transaction_id) WHERE e.id=$1",
    )
    .bind(event_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(marker);
    assert_eq!(refunded, 1000);

    // 3. Unknown transaction status fails closed to 'pending' (non-qualifying).
    let unknown_body = json!({
        "id": "evt_unknown_status_1",
        "event": "transaction.created",
        "data": {
            "id": "tx_unknown_1",
            "amount": 100.0,
            "currency": "USD",
            "status": "in_review",
            "contact": { "email": "unsettled@example.com" }
        }
    })
    .to_string();
    let (st_unk, _) = send_webhook(&app, &unknown_body, Some(WEBHOOK_SECRET)).await;
    assert_eq!(st_unk, StatusCode::OK);
    let unk_hash = hash_donor_email("unsettled@example.com", HASH_SECRET).unwrap();
    assert!(
        !db::donations::email_hash_has_qualifying_donation(&state.pool, GUILD_ID, &unk_hash)
            .await
            .unwrap()
    );

    // 4. Snowflake guild_id serialized as JSON string on admin webhook events endpoint.
    let (st_wh, body_wh) = send_req(
        &app,
        Method::GET,
        "/api/admin/donations/webhooks",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_wh, StatusCode::OK);
    let wh_json: Value = serde_json::from_str(&body_wh).unwrap();
    assert_eq!(
        wh_json["events"][0]["guild_id"],
        Value::String(GUILD_ID.to_string())
    );

    // 5. SQL-backed donor link text search works cleanly with special LIKE characters escaped.
    let (st_search, body_search) = send_req(
        &app,
        Method::GET,
        "/api/admin/donations/links?search=r***r%40e***.com",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_search, StatusCode::OK, "body={body_search}");
    let search_json: Value = serde_json::from_str(&body_search).unwrap();
    assert_eq!(search_json["total"], 1);
}

#[tokio::test]
async fn givebutter_reconciliation_handles_over_25_pages_and_deduplicates_truncation_alerts() {
    use wlm_discord_bot::bot::donations::givebutter::fetch_givebutter_transactions_with_meta;
    use wlm_discord_bot::bot::donations::reconcile::{
        RECONCILE_MAX_PAGES, TRUNCATION_ALERT_COOLDOWN_HOURS, format_truncation_warning,
        run_donation_reconciliation, should_notify_reconciliation_alert,
    };

    const TOTAL_PAGES: usize = 28;
    let mock_gb = Router::new().route(
        "/transactions",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
            let next = if page < TOTAL_PAGES {
                json!(format!("http://mock/transactions?page={}", page + 1))
            } else {
                Value::Null
            };
            Json(json!({
                "data": [{
                    "id": format!("gb_multipage_tx_{page:03}"),
                    "amount": 15.0,
                    "currency": "USD",
                    "status": "succeeded",
                    "created_at": "2026-12-01T12:00:00Z",
                    "contact": { "email": format!("supporter{page}@example.org") }
                }],
                "links": { "next": next },
                "meta": {
                    "current_page": page,
                    "last_page": TOTAL_PAGES,
                    "total": TOTAL_PAGES
                }
            }))
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let _mock_server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_gb).await;
    }));

    let mut extra = HashMap::new();
    extra.insert("GIVEBUTTER_API_KEY".into(), "gb_test_api_key".into());
    extra.insert(
        "GIVEBUTTER_API_BASE_URL".into(),
        format!("http://{mock_addr}"),
    );

    let mut state = test_state_with_overrides(extra).await;
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Direct fetch against >25 pages completes without truncation under RECONCILE_MAX_PAGES.
    let fetch = fetch_givebutter_transactions_with_meta(
        &state.http_client,
        &format!("http://{mock_addr}"),
        "gb_test_api_key",
        RECONCILE_MAX_PAGES,
    )
    .await
    .unwrap();
    assert!(!fetch.truncated);
    assert!(!fetch.stopped_on_duplicate_page);
    assert_eq!(fetch.pages_fetched, TOTAL_PAGES);
    assert_eq!(fetch.transactions.len(), TOTAL_PAGES);
    assert_eq!(fetch.last_page, Some(TOTAL_PAGES));
    assert_eq!(fetch.total_transactions, Some(TOTAL_PAGES as u64));

    // 2. Full reconciliation across 28 pages populates all 28 records without truncation warning;
    // the subsequent hourly scheduler run reports status == "ok" with 0 drift.
    let first_run = run_donation_reconciliation(&state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(first_run.provider_count, TOTAL_PAGES as i64);
    assert_eq!(first_run.ledger_count, TOTAL_PAGES as i64);
    assert_eq!(first_run.records_upserted, TOTAL_PAGES as i64);
    assert!(
        first_run.error_message.is_none(),
        "28-page sync must not record a truncation warning: {:?}",
        first_run.error_message
    );

    let second_run = run_donation_reconciliation(&state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(second_run.status, "ok");
    assert_eq!(second_run.provider_count, TOTAL_PAGES as i64);
    assert_eq!(second_run.ledger_count, TOTAL_PAGES as i64);
    assert_eq!(second_run.drift_count, 0);
    assert!(second_run.error_message.is_none());

    // 3. Duplicate-page loop aborts as `drift_detected` with an accurate repeated-page warning
    // (never silently succeeds as `ok` or claims the 250-page ceiling). Because Discord is offline
    // in tests, `notify_reconciliation_alert` returns false and MUST NOT set the alert watermark.
    let loop_mock = Router::new().route(
        "/transactions",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
            Json(json!({
                "data": [{
                    "id": "gb_loop_stuck_tx",
                    "amount": 10.0,
                    "currency": "USD",
                    "status": "succeeded",
                    "created_at": "2026-12-01T12:00:00Z",
                    "contact": { "email": "loop@example.org" }
                }],
                "links": { "next": format!("http://mock/transactions?page={}", page + 1) },
                "meta": { "current_page": page, "last_page": 10, "total": 100 }
            }))
        }),
    );
    let loop_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let loop_addr = loop_listener.local_addr().unwrap();
    let _loop_server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(loop_listener, loop_mock).await;
    }));
    let mut loop_cfg = state.config.clone();
    loop_cfg.givebutter_api_base_url = format!("http://{loop_addr}");
    let mut loop_state = AppState::new(
        state.pool.clone(),
        loop_cfg,
        vec![],
        CancellationToken::new(),
    );
    loop_state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let loop_run = run_donation_reconciliation(&loop_state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(loop_run.status, "drift_detected");
    let loop_warn = loop_run.error_message.as_deref().unwrap_or("");
    assert!(
        loop_warn.contains("repeated page with zero unseen transactions"),
        "expected repeated-page warning, got: {loop_warn}"
    );
    assert!(!loop_warn.contains("250-page ceiling"));

    // 4. Truncation alert watermark dedup against PostgreSQL:
    // Because no Discord alert card has been delivered yet, even the completed `drift_detected` +
    // warning row from `loop_run` must NOT suppress alerting.
    let recent_before_send = db::donations::has_recent_truncation_alert(
        &state.pool,
        GUILD_ID,
        TRUNCATION_ALERT_COOLDOWN_HOURS,
    )
    .await
    .unwrap();
    assert!(
        !recent_before_send,
        "unsent Discord alert must not set the 24h truncation alert watermark"
    );
    assert!(should_notify_reconciliation_alert(
        "scheduler",
        "drift_detected",
        true,
        0,
        0,
        recent_before_send
    ));

    // Once Discord actually delivers the alert card, the per-guild watermark is recorded in
    // `scheduled_job_runs`, suppressing duplicate hourly scheduler alerts within 24h while still
    // allowing manual triggers and refund/revocation alerts immediately.
    db::donations::record_truncation_alert_sent(&state.pool, GUILD_ID)
        .await
        .unwrap();

    let recent_after_send = db::donations::has_recent_truncation_alert(
        &state.pool,
        GUILD_ID,
        TRUNCATION_ALERT_COOLDOWN_HOURS,
    )
    .await
    .unwrap();
    assert!(recent_after_send);
    assert!(!should_notify_reconciliation_alert(
        "scheduler",
        "drift_detected",
        true,
        0,
        0,
        recent_after_send
    ));
    assert!(should_notify_reconciliation_alert(
        "manual",
        "drift_detected",
        true,
        0,
        0,
        recent_after_send
    ));
    assert!(should_notify_reconciliation_alert(
        "scheduler",
        "drift_detected",
        true,
        1,
        0,
        recent_after_send
    ));
    assert!(should_notify_reconciliation_alert(
        "scheduler",
        "drift_detected",
        true,
        0,
        1,
        recent_after_send
    ));

    // Guild isolation & zero-hour window check.
    assert!(
        !db::donations::has_recent_truncation_alert(
            &state.pool,
            GUILD_ID + 1,
            TRUNCATION_ALERT_COOLDOWN_HOURS,
        )
        .await
        .unwrap()
    );
    assert!(
        !db::donations::has_recent_truncation_alert(&state.pool, GUILD_ID, 0)
            .await
            .unwrap()
    );

    // Simulate multiple suppressed hourly runs persisting completed `drift_detected` + warning
    // rows into `donation_reconciliation_runs` within the last 24h while aging the alert
    // watermark past 24h: alerts MUST resume after 24h (no indefinite sliding-window silence!).
    let ceiling_warning =
        format_truncation_warning(250, 250, 25_000, Some(280), Some(27_950), false);
    for _ in 0..3 {
        let suppressed =
            db::donations::create_reconciliation_run(&state.pool, GUILD_ID, "scheduler", 25_000)
                .await
                .unwrap();
        db::donations::complete_reconciliation_run(
            &state.pool,
            suppressed.id,
            "drift_detected",
            25_000,
            25_000,
            25_000,
            0,
            0,
            0,
            Some(&ceiling_warning),
        )
        .await
        .unwrap();
    }
    let aged_ts = (Utc::now() - Duration::hours(TRUNCATION_ALERT_COOLDOWN_HOURS + 1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query(
        "UPDATE scheduled_job_runs SET last_run_at = $3 WHERE guild_id = $1 AND job_name = $2",
    )
    .bind(GUILD_ID as i64)
    .bind(db::donations::JOB_DONATION_TRUNCATION_ALERT)
    .bind(&aged_ts)
    .execute(&state.pool)
    .await
    .unwrap();

    let recent_after_expiry = db::donations::has_recent_truncation_alert(
        &state.pool,
        GUILD_ID,
        TRUNCATION_ALERT_COOLDOWN_HOURS,
    )
    .await
    .unwrap();
    assert!(
        !recent_after_expiry,
        "suppressed hourly runs in donation_reconciliation_runs must not reset the 24h alert watermark"
    );
    assert!(should_notify_reconciliation_alert(
        "scheduler",
        "drift_detected",
        true,
        0,
        0,
        recent_after_expiry
    ));
}

#[tokio::test]
async fn givebutter_reconciliation_recovers_from_429_and_marks_mid_pagination_failures_as_failed() {
    use axum::response::IntoResponse;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wlm_discord_bot::bot::donations::reconcile::run_donation_reconciliation;

    // 1. Transient HTTP 429 with Retry-After: 0 on page 2 recovers cleanly during full reconciliation.
    let retry_hits = Arc::new(AtomicUsize::new(0));
    let retry_hits_bg = Arc::clone(&retry_hits);
    let mock_429_ok = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let retry_hits = Arc::clone(&retry_hits_bg);
            async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                if page == 2 && retry_hits.fetch_add(1, Ordering::SeqCst) == 0 {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(header::RETRY_AFTER, "0")],
                        Json(json!({ "message": "Slow down" })),
                    )
                        .into_response();
                }
                let next = if page < 2 {
                    json!("http://mock/transactions?page=2")
                } else {
                    Value::Null
                };
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": [{
                            "id": format!("gb_reconcile_429_p{page}"),
                            "amount": 25.0,
                            "currency": "USD",
                            "status": "succeeded",
                            "created_at": "2026-12-01T12:00:00Z",
                            "contact": { "email": format!("retry-rec-{page}@example.org") }
                        }],
                        "links": { "next": next },
                        "meta": { "current_page": page, "last_page": 2, "total": 2 }
                    })),
                )
                    .into_response()
            }
        }),
    );

    let l_ok = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_ok = l_ok.local_addr().unwrap();
    let _s_ok = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(l_ok, mock_429_ok).await;
    }));

    let mut extra = HashMap::new();
    extra.insert("GIVEBUTTER_API_KEY".into(), "gb_test_api_key".into());
    extra.insert(
        "GIVEBUTTER_API_BASE_URL".into(),
        format!("http://{addr_ok}"),
    );
    let mut state = test_state_with_overrides(extra).await;
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();

    let run_ok = run_donation_reconciliation(&state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(retry_hits.load(Ordering::SeqCst), 2);
    assert_eq!(run_ok.provider_count, 2);
    assert_eq!(run_ok.records_upserted, 2);
    assert!(run_ok.error_message.is_none());

    // 2. Persistent HTTP 429 on page 2 exhausts retries and records status == "failed".
    let exhaust_hits = Arc::new(AtomicUsize::new(0));
    let exhaust_hits_bg = Arc::clone(&exhaust_hits);
    let mock_429_fail = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let exhaust_hits = Arc::clone(&exhaust_hits_bg);
            async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                if page == 2 {
                    exhaust_hits.fetch_add(1, Ordering::SeqCst);
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(header::RETRY_AFTER, "0")],
                        Json(json!({ "message": "Persistent 429" })),
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": [{
                            "id": "gb_reconcile_429_fail_p1",
                            "amount": 10.0,
                            "currency": "USD",
                            "status": "succeeded",
                            "created_at": "2026-12-01T12:00:00Z",
                            "contact": { "email": "fail429@example.org" }
                        }],
                        "links": { "next": "http://mock/transactions?page=2" },
                        "meta": { "current_page": 1, "last_page": 2, "total": 2 }
                    })),
                )
                    .into_response()
            }
        }),
    );
    let l_429 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_429 = l_429.local_addr().unwrap();
    let _s_429 = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(l_429, mock_429_fail).await;
    }));
    let mut cfg_429 = state.config.clone();
    cfg_429.givebutter_api_base_url = format!("http://{addr_429}");
    let mut state_429 = AppState::new(
        state.pool.clone(),
        cfg_429,
        vec![],
        CancellationToken::new(),
    );
    state_429.http_client = reqwest::Client::builder().no_proxy().build().unwrap();

    let run_429 = run_donation_reconciliation(&state_429, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(run_429.status, "failed");
    assert_eq!(exhaust_hits.load(Ordering::SeqCst), 5);
    assert!(
        run_429
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("HTTP 429 on page 2")
    );

    // 3. Mid-pagination HTTP 500 and invalid JSON both finalize the run as "failed".
    let mock_500 = Router::new().route(
        "/transactions",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
            if page == 2 {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "server error" })),
                )
                    .into_response();
            }
            (
                StatusCode::OK,
                Json(json!({
                    "data": [{
                        "id": "gb_reconcile_500_p1",
                        "amount": 10.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-01T12:00:00Z",
                        "contact": { "email": "fail500@example.org" }
                    }],
                    "links": { "next": "http://mock/transactions?page=2" },
                    "meta": { "current_page": 1, "last_page": 2, "total": 2 }
                })),
            )
                .into_response()
        }),
    );
    let l_500 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_500 = l_500.local_addr().unwrap();
    let _s_500 = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(l_500, mock_500).await;
    }));
    let mut cfg_500 = state.config.clone();
    cfg_500.givebutter_api_base_url = format!("http://{addr_500}");
    let mut state_500 = AppState::new(
        state.pool.clone(),
        cfg_500,
        vec![],
        CancellationToken::new(),
    );
    state_500.http_client = reqwest::Client::builder().no_proxy().build().unwrap();

    let run_500 = run_donation_reconciliation(&state_500, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(run_500.status, "failed");
    assert!(
        run_500
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("HTTP 500 on page 2")
    );

    let mock_bad_json = Router::new().route(
        "/transactions",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
            if page == 2 {
                return (StatusCode::OK, "{broken-json").into_response();
            }
            (
                StatusCode::OK,
                Json(json!({
                    "data": [{
                        "id": "gb_reconcile_badjson_p1",
                        "amount": 10.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-01T12:00:00Z",
                        "contact": { "email": "badjson@example.org" }
                    }],
                    "links": { "next": "http://mock/transactions?page=2" },
                    "meta": { "current_page": 1, "last_page": 2, "total": 2 }
                })),
            )
                .into_response()
        }),
    );
    let l_bad = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_bad = l_bad.local_addr().unwrap();
    let _s_bad = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(l_bad, mock_bad_json).await;
    }));
    let mut cfg_bad = state.config.clone();
    cfg_bad.givebutter_api_base_url = format!("http://{addr_bad}");
    let mut state_bad = AppState::new(
        state.pool.clone(),
        cfg_bad,
        vec![],
        CancellationToken::new(),
    );
    state_bad.http_client = reqwest::Client::builder().no_proxy().build().unwrap();

    let run_bad = run_donation_reconciliation(&state_bad, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(run_bad.status, "failed");
    assert!(
        run_bad
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("Failed to parse Givebutter API response JSON")
    );
}

#[tokio::test]
async fn late_refund_webhook_does_not_duplicate_a_provider_snapshot_or_revoke_the_link() {
    let state = test_state_with_overrides(HashMap::new()).await;
    let app = build_router(state.clone());
    for (tag, before) in [("snapshot-first", true), ("event-first", false)] {
        let mail = format!("{tag}@example.com");
        let tx = UpsertDonationRecordInput {
            guild_id: GUILD_ID,
            provider: "givebutter".into(),
            external_transaction_id: tag.into(),
            donor_email_hash: Some(hash_donor_email(&mail, HASH_SECRET).unwrap()),
            masked_email: Some(mask_email(&mail)),
            amount_cents: 5000,
            refunded_cents: 2500,
            currency: "USD".into(),
            status: "partially_refunded".into(),
            is_recurring: false,
            campaign_code: None,
            donated_at: "2026-12-01T00:00:00Z".into(),
            refunded_at: Some("2026-12-02T00:00:00Z".into()),
            source: "reconciliation".into(),
        };
        let original = UpsertDonationRecordInput {
            refunded_cents: 0,
            status: "succeeded".into(),
            refunded_at: None,
            ..tx.clone()
        };
        upsert_donation_record(&state.pool, if before { &tx } else { &original })
            .await
            .unwrap();
        let link = db::donations::create_or_reactivate_admin_link(
            &state.pool,
            GUILD_ID,
            MEMBER_A,
            &mail,
            ADMIN_ID,
            true,
            HASH_SECRET,
        )
        .await
        .unwrap()
        .link;
        for (delivery, refund, total) in [(1, 1, 2500), (1, 1, 2500), (2, 1, 2500), (3, 2, 5000)] {
            let payload = json!({
                "id": format!("event-{tag}-{delivery}"),"event":"refund.created",
                "data":{"id":format!("refund-{tag}-{refund}"),"transaction_id":tag,"amount":25.0}
            })
            .to_string();
            let (status, body) = send_webhook(&app, &payload, Some(WEBHOOK_SECRET)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            if !before && delivery == 1 {
                db::donations::records::upsert_donation_records_batch(
                    &state.pool,
                    std::slice::from_ref(&tx),
                )
                .await
                .unwrap();
            }
            let balance:i64=sqlx::query_scalar("SELECT refunded_cents FROM donation_records WHERE guild_id=$1 AND external_transaction_id=$2")
                .bind(GUILD_ID as i64).bind(tag).fetch_one(&state.pool).await.unwrap();
            assert_eq!(balance, total);
            let current = db::donations::get_link_by_id(&state.pool, GUILD_ID, link.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                current.status,
                if total == 5000 { "revoked" } else { "verified" }
            );
        }
    }
}

#[tokio::test]
async fn only_a_fresh_partial_snapshot_can_flag_a_legacy_refund_for_review() {
    let pool = test_pool().await;
    let full = UpsertDonationRecordInput {
        guild_id: GUILD_ID,
        provider: "givebutter".into(),
        external_transaction_id: "historical-refund".into(),
        donor_email_hash: Some(hash_donor_email("historical@example.com", HASH_SECRET).unwrap()),
        masked_email: Some(mask_email("historical@example.com")),
        amount_cents: 5000,
        refunded_cents: 5000,
        currency: "USD".into(),
        status: "refunded".into(),
        is_recurring: false,
        campaign_code: None,
        donated_at: "2026-12-01T00:00:00Z".into(),
        refunded_at: Some("2026-12-02T00:00:00Z".into()),
        source: "reconciliation".into(),
    };
    let initial = upsert_donation_record(&pool, &full).await.unwrap();
    let partial = UpsertDonationRecordInput {
        refunded_cents: 2500,
        status: "partially_refunded".into(),
        ..full.clone()
    };
    assert!(
        !upsert_donation_record(&pool, &partial)
            .await
            .unwrap()
            .requires_refund_review
    );
    // Simulate a pre-upgrade candidate. This should never change a balance automatically.
    sqlx::query("UPDATE donation_records SET legacy_refund_review_cents=0 WHERE id=$1")
        .bind(initial.record.id)
        .execute(&pool)
        .await
        .unwrap();
    let batch = db::donations::records::upsert_donation_records_batch(
        &pool,
        std::slice::from_ref(&partial),
    )
    .await
    .unwrap();
    assert!(batch.records[0].requires_refund_review);
    assert_eq!(batch.records[0].record.refunded_cents, 5000);
    assert_eq!(batch.drift_count, 1);
    assert!(batch.refunded_email_hashes.is_empty());
    assert!(
        upsert_donation_record(&pool, &partial)
            .await
            .unwrap()
            .requires_refund_review
    );
    assert!(
        !upsert_donation_record(&pool, &full)
            .await
            .unwrap()
            .requires_refund_review
    );
    assert!(
        !upsert_donation_record(&pool, &partial)
            .await
            .unwrap()
            .requires_refund_review
    );
}
