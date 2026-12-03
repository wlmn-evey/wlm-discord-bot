mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db::qa::{self, QaSettingsUpdate};
use wlm_discord_bot::state::AppState;

use common::{create_signed_member_session_cookie, test_pool};

const GUILD_ID: u64 = 1_382_491_029_384_756_289;
const ADMIN_ID: u64 = 1_382_491_029_384_756_100;
const MEMBER_A: u64 = 1_382_491_029_384_756_201;
const MEMBER_B: u64 = 1_382_491_029_384_756_202;
const API_KEY: &str = "super-secret-wlmn-site-public-qa-key-32bytes";

async fn build_test_app() -> (AppState, axum::Router) {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert("PUBLIC_API_ORIGINS".into(), "https://wlmn.org".into());
    env.insert("PUBLIC_QA_API_KEY".into(), API_KEY.into());

    let config = AppConfig::from_map(&env);
    let state = AppState::new(pool, config, vec![], CancellationToken::new());
    let router = api::build_router(state.clone());
    (state, router)
}

async fn read_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn public_qa_read_endpoints_are_approved_only_and_never_leak_author_ids() {
    let (state, router) = build_test_app().await;

    let cat_visible = qa::create_category(
        &state.pool,
        GUILD_ID,
        "Pronouns & Identity",
        Some("Everyday pronoun guidance"),
        1,
        None,
        ADMIN_ID,
    )
    .await
    .unwrap();
    let cat_hidden = qa::create_category(
        &state.pool,
        GUILD_ID,
        "Hidden Staff Drafts",
        None,
        2,
        None,
        ADMIN_ID,
    )
    .await
    .unwrap();
    qa::update_category(
        &state.pool,
        GUILD_ID,
        cat_hidden.id,
        None,
        None,
        None,
        Some(false),
        None,
    )
    .await
    .unwrap();

    let tag_basics = qa::create_tag(&state.pool, GUILD_ID, "Basics")
        .await
        .unwrap();

    // Create 1 approved question, 1 pending question, 1 rejected question, 1 closed question
    let q_approved = qa::ask_question(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        cat_visible.id,
        "How should I politely ask someone their pronouns?",
        "I want to be respectful when meeting someone new at work.",
        &[tag_basics.id],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(
        &state.pool,
        GUILD_ID,
        q_approved.id,
        ADMIN_ID,
        "approved",
        None,
    )
    .await
    .unwrap();

    let q_pending = qa::ask_question(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        cat_visible.id,
        "Pending question that must never appear publicly",
        "This question has not been reviewed by staff yet.",
        &[tag_basics.id],
        false,
    )
    .await
    .unwrap();

    let q_rejected = qa::ask_question(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        cat_visible.id,
        "Rejected question that must never appear publicly",
        "This question was rejected during moderation.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(
        &state.pool,
        GUILD_ID,
        q_rejected.id,
        ADMIN_ID,
        "rejected",
        Some("Needs more context"),
    )
    .await
    .unwrap();

    let q_closed = qa::ask_question(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        cat_visible.id,
        "Closed question should not appear in public browse",
        "This question was approved and then closed by staff.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(
        &state.pool,
        GUILD_ID,
        q_closed.id,
        ADMIN_ID,
        "approved",
        None,
    )
    .await
    .unwrap();
    qa::close_question(
        &state.pool,
        GUILD_ID,
        q_closed.id,
        ADMIN_ID,
        "Duplicate",
        Some("SUPER SECRET INTERNAL NOTE"),
    )
    .await
    .unwrap();

    // Add 1 approved answer and 1 pending answer on q_approved
    let ans_approved = qa::submit_answer(
        &state.pool,
        GUILD_ID,
        q_approved.id,
        MEMBER_B,
        "Lead by sharing your own pronouns first — it makes the space welcoming.",
        false,
    )
    .await
    .unwrap();
    qa::moderate_answer(
        &state.pool,
        GUILD_ID,
        ans_approved.id,
        ADMIN_ID,
        "approved",
        None,
    )
    .await
    .unwrap();

    let _ans_pending = qa::submit_answer(
        &state.pool,
        GUILD_ID,
        q_approved.id,
        ADMIN_ID,
        "Pending answer that must never leak to anonymous visitors.",
        false,
    )
    .await
    .unwrap();

    // 1. Meta endpoint: only enabled category, approved-only counts
    let meta_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/qa/meta")
                .header(header::ORIGIN, "https://wlmn.org")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(meta_resp.status(), StatusCode::OK);
    assert_eq!(
        meta_resp
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "https://wlmn.org"
    );
    assert_eq!(
        meta_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=30"
    );
    let vary_meta = meta_resp
        .headers()
        .get(header::VARY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(vary_meta.contains("Cookie") && vary_meta.contains("Authorization"));
    let meta = read_json(meta_resp).await;
    assert_eq!(meta["enabled"], true);
    assert_eq!(meta["public_web_enabled"], true);
    assert_eq!(meta["approved_question_count"], 1);
    assert_eq!(meta["categories"].as_array().unwrap().len(), 1);
    assert_eq!(meta["categories"][0]["slug"], "pronouns-identity");
    assert_eq!(meta["categories"][0]["approved_question_count"], 1);
    assert_eq!(meta["tags"][0]["approved_question_count"], 1);

    // 2. List & search by slug: strictly approved-only, zero author_id leakage
    let list_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/qa/questions?category_slug=pronouns-identity&tag_slug=basics&q=pronouns")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let vary_list = list_resp
        .headers()
        .get(header::VARY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(vary_list.contains("Cookie") && vary_list.contains("Authorization"));
    let list_json = read_json(list_resp).await;
    let raw_list = list_json.to_string();
    assert_eq!(list_json["total"], 1);
    assert_eq!(list_json["questions"][0]["id"], q_approved.id);
    assert_eq!(
        list_json["questions"][0]["author_display_name"],
        "Anonymous"
    );
    assert_eq!(list_json["questions"][0]["is_anonymous"], true);
    assert!(list_json["questions"][0].get("author_id").is_none());
    assert!(!raw_list.contains(&MEMBER_A.to_string()));
    assert!(!raw_list.contains("SUPER SECRET INTERNAL NOTE"));

    // 2b. LIKE wildcards (`%` and `_`) are escaped in public search
    for wildcard in ["%25", "_"] {
        let wc_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/public/qa/questions?q={wildcard}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wc_resp.status(), StatusCode::OK);
        assert_eq!(read_json(wc_resp).await["total"], 0);
    }

    // 3. Detail endpoint: approved answers only, count_view=false respects opt-out
    let detail_no_count = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/qa/questions/{}?count_view=false",
                    q_approved.id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_no_count.status(), StatusCode::OK);
    let detail1 = read_json(detail_no_count).await;
    assert_eq!(detail1["question"]["view_count"], 0);
    assert_eq!(detail1["answers_total"], 1);
    assert_eq!(detail1["answers"].as_array().unwrap().len(), 1);
    assert_eq!(detail1["answers"][0]["id"], ans_approved.id);
    assert!(detail1["answers"][0].get("author_id").is_none());
    assert!(!detail1.to_string().contains(&MEMBER_B.to_string()));

    let detail_counted = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/public/qa/questions/{}", q_approved.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_counted.status(), StatusCode::OK);
    let vary_detail = detail_counted
        .headers()
        .get(header::VARY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(vary_detail.contains("Cookie") && vary_detail.contains("Authorization"));
    let detail2 = read_json(detail_counted).await;
    assert_eq!(detail2["question"]["view_count"], 1);

    // Immediate repeat view from the same client is debounced (view_count stays 1)
    let detail_debounced = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/public/qa/questions/{}", q_approved.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_debounced.status(), StatusCode::OK);
    let detail3 = read_json(detail_debounced).await;
    assert_eq!(detail3["question"]["view_count"], 1);

    // 4. Non-approved questions return 404 on public detail
    for hidden_id in [q_pending.id, q_rejected.id, q_closed.id] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/public/qa/questions/{hidden_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    // 5. Turning `public_web_enabled` off blocks public endpoints cleanly
    qa::upsert_settings(
        &state.pool,
        GUILD_ID,
        &QaSettingsUpdate {
            enabled: true,
            public_web_enabled: false,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: true,
            forum_auto_archive_on_close: true,
            escalation_enabled: true,
            xp_awards_enabled: false,
            xp_accepted_answer: 25,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 3,
            questions_per_day: 5,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();

    let disabled_list = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/qa/questions")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disabled_list.status(), StatusCode::FORBIDDEN);

    let disabled_meta = router
        .oneshot(
            Request::builder()
                .uri("/api/public/qa/meta")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disabled_meta.status(), StatusCode::OK);
    let disabled_meta_json = read_json(disabled_meta).await;
    assert_eq!(disabled_meta_json["public_web_enabled"], false);
    assert_eq!(disabled_meta_json["approved_question_count"], 0);
}

#[tokio::test]
async fn public_qa_bearer_api_key_and_member_session_full_lifecycle_and_staff_isolation() {
    let (state, router) = build_test_app().await;

    let cat = qa::create_category(&state.pool, GUILD_ID, "General", None, 1, None, ADMIN_ID)
        .await
        .unwrap();

    // 1. Invalid Bearer key fails closed (401)
    let bad_key = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/public/qa/questions")
                .header(header::AUTHORIZATION, "Bearer wrong-key")
                .header("x-wlm-user-id", MEMBER_A.to_string())
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "category_id": cat.id,
                        "title": "Should be rejected by bad key",
                        "body": "Body text long enough to pass validation."
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_key.status(), StatusCode::UNAUTHORIZED);

    // 2. Signed regular Discord Member session cookie lifecycle (works offline without Bearer bypass)
    let member_a_cookie =
        create_signed_member_session_cookie(&state, "sess-regular-member-a", MEMBER_A, true).await;
    let member_b_cookie =
        create_signed_member_session_cookie(&state, "sess-regular-member-b", MEMBER_B, true).await;

    let create_q = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/public/qa/questions")
                .header(header::COOKIE, &member_a_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "category_id": cat.id,
                        "title": "What resources help families learn more?",
                        "body": "Looking for welcoming beginner-friendly reading recommendations."
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_q.status(), StatusCode::CREATED);
    let created_q = read_json(create_q).await;
    let qid = created_q["id"].as_i64().unwrap();
    assert_eq!(created_q["status"], "pending");
    assert_eq!(created_q["is_anonymous"], true);

    // Member A sees their own pending question in my-questions; Member B sees none
    let my_a = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/qa/my-questions")
                .header(header::COOKIE, &member_a_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(my_a.status(), StatusCode::OK);
    let my_a_json = read_json(my_a).await;
    assert_eq!(my_a_json["total"], 1);
    assert_eq!(my_a_json["questions"][0]["id"], qid);

    let my_b = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/public/qa/my-questions")
                .header(header::COOKIE, &member_b_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(my_b.status(), StatusCode::OK);
    assert_eq!(read_json(my_b).await["total"], 0);

    // Author edits pending question via PUT
    let edit_q = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/public/qa/questions/{qid}"))
                .header(header::COOKIE, &member_a_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "title": "What beginner resources help families learn more?",
                        "body": "Looking for welcoming beginner-friendly reading and podcast recommendations."
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(edit_q.status(), StatusCode::OK);

    // Staff approves question
    qa::moderate_question(&state.pool, GUILD_ID, qid, ADMIN_ID, "approved", None)
        .await
        .unwrap();

    // 3. Regular non-staff Discord Member OAuth cookie works on /api/member/me & Public Q&A writes,
    //    is strictly blocked (403) from Staff endpoints, and does NOT get revoked when hitting /api/auth/me!
    let staff_me_denied = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/me")
                .header(header::COOKIE, &member_b_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(staff_me_denied.status(), StatusCode::FORBIDDEN);

    let member_me_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/member/me")
                .header(header::COOKIE, &member_b_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_me_ok.status(), StatusCode::OK);
    let member_me_json = read_json(member_me_ok).await;
    assert_eq!(member_me_json["user_id"], MEMBER_B.to_string());
    assert_eq!(member_me_json["is_staff"], false);
    assert_eq!(member_me_json["is_guild_member"], true);

    // Member B submits an answer via cookie session (requires X-Requested-With)
    let ans_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/public/qa/questions/{qid}/answers"))
                .header(header::COOKIE, &member_b_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "body": "PFLAG's Our Trans Loved Ones guide is an awesome starting point!",
                        "show_author_name": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ans_resp.status(), StatusCode::CREATED);
    let ans_id = read_json(ans_resp).await["id"].as_i64().unwrap();

    // Staff approves Member B's answer
    qa::moderate_answer(&state.pool, GUILD_ID, ans_id, ADMIN_ID, "approved", None)
        .await
        .unwrap();

    // Member B upvotes Member A's question
    let vote_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/public/qa/votes")
                .header(header::COOKIE, &member_b_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "target_type": "question",
                        "target_id": qid,
                        "value": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(vote_resp.status(), StatusCode::OK);
    assert_eq!(read_json(vote_resp).await["vote_score"], 1);

    // Member A accepts Member B's answer
    let accept_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/public/qa/questions/{qid}/accept/{ans_id}"))
                .header(header::COOKIE, &member_a_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accept_resp.status(), StatusCode::OK);

    // Detail fetched as Member B includes `my_vote: 1` and `is_author` on their answer
    let detail_b = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/public/qa/questions/{qid}?count_view=false"))
                .header(header::COOKIE, &member_b_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_b.status(), StatusCode::OK);
    let detail_b_json = read_json(detail_b).await;
    assert_eq!(detail_b_json["question"]["my_vote"], 1);
    assert_eq!(detail_b_json["question"]["is_author"], false);
    assert_eq!(detail_b_json["question"]["accepted_answer_id"], ans_id);
    assert_eq!(detail_b_json["answers"][0]["is_accepted"], true);
    assert_eq!(detail_b_json["answers"][0]["is_author"], true);

    // Vote rate limit applies to ALL state changes (insert #1 already happened; remove #2 & re-insert #3
    // succeed, then 4th state change returns 429 Too Many Requests).
    for val in [1, 1] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/public/qa/votes")
                    .header(header::COOKIE, &member_b_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "target_type": "question",
                            "target_id": qid,
                            "value": val
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
    let rate_limited_vote = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/public/qa/votes")
                .header(header::COOKIE, &member_b_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "target_type": "question",
                        "target_id": qid,
                        "value": 1
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rate_limited_vote.status(), StatusCode::TOO_MANY_REQUESTS);
}
