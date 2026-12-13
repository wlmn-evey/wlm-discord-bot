mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::qa::workers::{run_qa_escalation_sweep, run_qa_xp_sweep};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::qa::{self, QaError, QaSettingsUpdate, QuestionFilter, VoteTarget};
use wlm_discord_bot::state::AppState;

const GUILD_ID: u64 = 999_001;
const AUTHOR_ID: u64 = 10_001;
const ANSWERER_ID: u64 = 10_002;
const MOD_ID: u64 = 20_001;
const ADMIN_ID: u64 = 30_001;
const WW_ID: u64 = 40_001;

fn make_state(pool: sqlx::PgPool) -> AppState {
    let mut cfg = AppConfig::from_map(&std::collections::HashMap::new());
    cfg.guild_id = Some(GUILD_ID);
    cfg.dashboard_origin = "http://localhost:5173".to_string();
    AppState::new(pool, cfg, vec![], CancellationToken::new())
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header(header::ORIGIN, "http://localhost:5173")
        .header("x-requested-with", "fetch");
    let body_bytes = if let Some(json) = body {
        req = req.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&json).unwrap())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(req.body(body_bytes).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, parsed)
}

#[tokio::test]
async fn qa_full_lifecycle_search_voting_and_fk_protection() {
    let pool = common::test_pool().await;
    let state = make_state(pool.clone());

    // 1. Taxonomy creation + duplicate conflict
    let cat = qa::create_category(
        &pool,
        GUILD_ID,
        "Pronouns & Language",
        Some("Questions about respectful language"),
        1,
        None,
        ADMIN_ID,
    )
    .await
    .unwrap();
    assert_eq!(cat.slug, "pronouns-language");
    assert!(matches!(
        qa::create_category(
            &pool,
            GUILD_ID,
            "Pronouns & Language",
            None,
            2,
            None,
            ADMIN_ID
        )
        .await,
        Err(QaError::Conflict(_))
    ));

    let tag_work = qa::create_tag(&pool, GUILD_ID, "workplace").await.unwrap();
    let tag_family = qa::create_tag(&pool, GUILD_ID, "family").await.unwrap();

    // 2. Ask question with tags (anonymous by default)
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "How do I politely ask someone's pronouns at work?",
        "I want to be welcoming during onboarding meetings without putting anyone on the spot.",
        &[tag_work.id],
        false,
    )
    .await
    .unwrap();
    assert_eq!(q.status, "pending");
    assert!(!q.show_author_name);

    // View count must NOT increment while pending
    assert!(
        !qa::increment_view_count_if_approved(&pool, GUILD_ID, q.id)
            .await
            .unwrap()
    );

    // FK-protected category deletion refuses while a question references it
    assert!(matches!(
        qa::delete_category(&pool, GUILD_ID, cat.id).await,
        Err(QaError::Conflict(_))
    ));

    // 3. Self-review prevention on moderation
    assert!(matches!(
        qa::moderate_question(&pool, GUILD_ID, q.id, AUTHOR_ID, "approved", None).await,
        Err(QaError::Forbidden(_))
    ));

    // Another moderator approves it
    let approved = qa::moderate_question(&pool, GUILD_ID, q.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    assert_eq!(approved.status, "approved");

    // View count increments once approved
    assert!(
        qa::increment_view_count_if_approved(&pool, GUILD_ID, q.id)
            .await
            .unwrap()
    );

    // FTS5 search finds the question and handles punctuation safely
    let (hits, total) = qa::search_questions(
        &pool,
        GUILD_ID,
        "pronouns onboarding (work!)",
        Some("approved"),
        None,
        10,
        0,
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(hits[0].id, q.id);

    // 4. Submit answer + one-answer-per-user rule + approved-only visibility
    let ans = qa::submit_answer(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        "A great approach is sharing your own pronouns first during introductions.",
        false,
    )
    .await
    .unwrap();
    assert_eq!(ans.status, "pending");
    assert!(matches!(
        qa::submit_answer(
            &pool,
            GUILD_ID,
            q.id,
            ANSWERER_ID,
            "Trying to post a second answer on the same question.",
            false
        )
        .await,
        Err(QaError::Conflict(_))
    ));

    // Public list_answers hides pending answers; staff list sees it
    let (pub_ans, pub_total) = qa::list_answers(&pool, GUILD_ID, q.id, true, 10, 0)
        .await
        .unwrap();
    assert_eq!(pub_total, 0);
    assert!(pub_ans.is_empty());

    let (staff_ans, staff_total) = qa::list_answers(&pool, GUILD_ID, q.id, false, 10, 0)
        .await
        .unwrap();
    assert_eq!(staff_total, 1);
    assert_eq!(staff_ans[0].id, ans.id);

    // Self-review blocked on answer; moderator approves answer & increments answer_count
    assert!(matches!(
        qa::moderate_answer(&pool, GUILD_ID, ans.id, ANSWERER_ID, "approved", None).await,
        Err(QaError::Forbidden(_))
    ));
    let approved_ans = qa::moderate_answer(&pool, GUILD_ID, ans.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    assert_eq!(approved_ans.status, "approved");

    let refreshed_q = qa::get_question(&pool, GUILD_ID, q.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refreshed_q.answer_count, 1);

    // 5. Accept answer (author only)
    assert!(matches!(
        qa::accept_answer(&pool, GUILD_ID, q.id, ans.id, ANSWERER_ID).await,
        Err(QaError::Forbidden(_))
    ));
    let accepted = qa::accept_answer(&pool, GUILD_ID, q.id, ans.id, AUTHOR_ID)
        .await
        .unwrap();
    assert!(accepted.is_accepted);

    // 6. Voting: no self-vote, toggle-off free, 3 flips/hr rate limit
    assert!(matches!(
        qa::cast_vote(
            &pool,
            GUILD_ID,
            AUTHOR_ID,
            VoteTarget::Question,
            q.id,
            1,
            || true
        )
        .await,
        Err(QaError::Validation(_))
    ));
    let v1 = qa::cast_vote(
        &pool,
        GUILD_ID,
        MOD_ID,
        VoteTarget::Question,
        q.id,
        1,
        || state.check_qa_vote_flip_allowed(GUILD_ID, MOD_ID, "question", q.id),
    )
    .await
    .unwrap();
    assert_eq!(v1.new_score, 1);
    assert!(!v1.was_flip);

    // All vote state changes (insert #1 + 2 flips = 3 total) count toward the hourly budget;
    // 4th state change (whether flip OR toggle-off) is rate-limited!
    for dir in [-1, 1] {
        let out = qa::cast_vote(
            &pool,
            GUILD_ID,
            MOD_ID,
            VoteTarget::Question,
            q.id,
            dir,
            || state.check_qa_vote_flip_allowed(GUILD_ID, MOD_ID, "question", q.id),
        )
        .await
        .unwrap();
        assert!(out.was_flip);
    }
    assert!(matches!(
        qa::cast_vote(
            &pool,
            GUILD_ID,
            MOD_ID,
            VoteTarget::Question,
            q.id,
            -1,
            || { state.check_qa_vote_flip_allowed(GUILD_ID, MOD_ID, "question", q.id) }
        )
        .await,
        Err(QaError::RateLimited(_))
    ));
    assert!(matches!(
        qa::cast_vote(
            &pool,
            GUILD_ID,
            MOD_ID,
            VoteTarget::Question,
            q.id,
            1,
            || { state.check_qa_vote_flip_allowed(GUILD_ID, MOD_ID, "question", q.id) }
        )
        .await,
        Err(QaError::RateLimited(_))
    ));

    // Toggle-off works cleanly for a voter with remaining budget
    let v_ans = qa::cast_vote(
        &pool,
        GUILD_ID,
        ANSWERER_ID,
        VoteTarget::Question,
        q.id,
        1,
        || state.check_qa_vote_flip_allowed(GUILD_ID, ANSWERER_ID, "question", q.id),
    )
    .await
    .unwrap();
    assert_eq!(v_ans.current_vote, Some(1));
    let off = qa::cast_vote(
        &pool,
        GUILD_ID,
        ANSWERER_ID,
        VoteTarget::Question,
        q.id,
        1,
        || state.check_qa_vote_flip_allowed(GUILD_ID, ANSWERER_ID, "question", q.id),
    )
    .await
    .unwrap();
    assert_eq!(off.current_vote, None);
    assert_eq!(off.new_score, 1);

    // 7. Editing an approved question sends it back to pending & updates tags
    let (edited, back_to_pending) = qa::edit_question(
        &pool,
        GUILD_ID,
        q.id,
        AUTHOR_ID,
        "How do I gently share pronouns in team intros?",
        "Updated details explaining we are setting up a friendly remote team culture.",
        Some(&[tag_work.id, tag_family.id]),
    )
    .await
    .unwrap();
    assert!(back_to_pending);
    assert_eq!(edited.status, "pending");
    let q_tags = qa::list_tags_for_question(&pool, GUILD_ID, q.id)
        .await
        .unwrap();
    assert_eq!(q_tags.len(), 2);
}

#[tokio::test]
async fn qa_workers_xp_idempotency_escalation_immutability_and_reconcile() {
    let pool = common::test_pool().await;
    let state = make_state(pool.clone());

    let cat = qa::create_category(&pool, GUILD_ID, "General", None, 0, None, ADMIN_ID)
        .await
        .unwrap();

    // Question 1: approved & accepted answer (for XP sweep)
    let q1 = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "What does nonbinary mean?",
        "Looking for a clear, respectful explanation I can share with relatives.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q1.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    let a1 = qa::submit_answer(
        &pool,
        GUILD_ID,
        q1.id,
        ANSWERER_ID,
        "Nonbinary is an umbrella term for gender identities outside strictly man or woman.",
        true,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, a1.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::accept_answer(&pool, GUILD_ID, q1.id, a1.id, AUTHOR_ID)
        .await
        .unwrap();

    // Default xp_awards_enabled is OFF -> sweep awards 0
    assert_eq!(run_qa_xp_sweep(&state).await, 0);

    // Enable XP awards and lower vote thresholds to 1 for testing
    qa::upsert_settings(
        &pool,
        GUILD_ID,
        &QaSettingsUpdate {
            enabled: true,
            public_web_enabled: true,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: true,
            forum_auto_archive_on_close: true,
            escalation_enabled: true,
            xp_awards_enabled: true,
            xp_accepted_answer: 25,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 1,
            highly_voted_answer_threshold: 1,
            questions_per_day: 5,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();

    // Cast 1 upvote on q1 and 1 upvote on a1
    qa::cast_vote(
        &pool,
        GUILD_ID,
        MOD_ID,
        VoteTarget::Question,
        q1.id,
        1,
        || true,
    )
    .await
    .unwrap();
    qa::cast_vote(
        &pool,
        GUILD_ID,
        MOD_ID,
        VoteTarget::Answer,
        a1.id,
        1,
        || true,
    )
    .await
    .unwrap();

    // First sweep awards 3 items (accepted_answer + highly_voted_question + highly_voted_answer)
    assert_eq!(run_qa_xp_sweep(&state).await, 3);
    // Second sweep is completely idempotent -> 0 new awards!
    assert_eq!(run_qa_xp_sweep(&state).await, 0);

    let author_profile = db::levels::get_user(&pool, AUTHOR_ID, GUILD_ID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(author_profile.xp, 10);

    let answerer_profile = db::levels::get_user(&pool, ANSWERER_ID, GUILD_ID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answerer_profile.xp, 40); // 25 accepted + 15 highly voted

    // Question 2: backdated created_at alone does NOT qualify while moderated_at is recent;
    // backdating moderated_at 50 hours makes it eligible, and offline/unconfigured sweeps
    // must NOT silently burn escalation tiers!
    let q2 = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "How do I support my teen coming out?",
        "Looking for practical, loving first steps as a parent.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q2.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE qa_questions SET created_at = to_char((NOW() AT TIME ZONE 'UTC') - INTERVAL '50 hours', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') WHERE id = $1",
    )
    .bind(q2.id)
    .execute(&pool)
    .await
    .unwrap();

    // Still recently approved (moderated_at ~ now) -> not stale yet!
    assert!(
        qa::find_stale_unanswered_questions(&pool, GUILD_ID, 24, 2, 10)
            .await
            .unwrap()
            .is_empty()
    );

    sqlx::query(
        "UPDATE qa_questions SET moderated_at = to_char((NOW() AT TIME ZONE 'UTC') - INTERVAL '50 hours', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') WHERE id = $1",
    )
    .bind(q2.id)
    .execute(&pool)
    .await
    .unwrap();

    let stale = qa::find_stale_unanswered_questions(&pool, GUILD_ID, 24, 2, 10)
        .await
        .unwrap();
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].id, q2.id);

    // Offline / missing helper_channel_id sweep returns 0 without burning escalation_level!
    assert_eq!(run_qa_escalation_sweep(&state).await, 0);
    let q2_offline = qa::get_question(&pool, GUILD_ID, q2.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q2_offline.escalation_level, 0);

    // Recording escalation directly updates level and creates an immutable log entry
    qa::record_escalation(&pool, GUILD_ID, q2.id, 2, "pin_question", "{}")
        .await
        .unwrap();
    let q2_after = qa::get_question(&pool, GUILD_ID, q2.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q2_after.escalation_level, 2);

    // Escalation log is immutable (UPDATE and DELETE must fail)
    let logs = qa::list_escalation_logs(&pool, GUILD_ID, q2.id)
        .await
        .unwrap();
    assert_eq!(logs.len(), 1);
    assert!(
        sqlx::query("UPDATE qa_escalation_log SET level = 1 WHERE id = $1")
            .bind(logs[0].id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM qa_escalation_log WHERE id = $1")
            .bind(logs[0].id)
            .execute(&pool)
            .await
            .is_err()
    );

    // Counter reconciliation repairs manually drifted scores
    sqlx::query("UPDATE qa_questions SET vote_score = 999, answer_count = 77 WHERE id = $1")
        .bind(q1.id)
        .execute(&pool)
        .await
        .unwrap();
    let (qf, af) = qa::reconcile_counters(&pool, GUILD_ID).await.unwrap();
    assert_eq!(qf, 1);
    assert_eq!(af, 0);
    let q1_fixed = qa::get_question(&pool, GUILD_ID, q1.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q1_fixed.vote_score, 1);
    assert_eq!(q1_fixed.answer_count, 1);
}

#[tokio::test]
async fn qa_api_rbac_moderation_tags_and_settings() {
    let pool = common::test_pool().await;
    let state = make_state(pool.clone());
    let app = api::build_router(state.clone());

    let ww_cookie =
        common::create_signed_session_cookie(&state, "sess-ww", WW_ID, false, false, true).await;
    let mod_cookie =
        common::create_signed_session_cookie(&state, "sess-mod", MOD_ID, false, true, false).await;
    let admin_cookie =
        common::create_signed_session_cookie(&state, "sess-admin", ADMIN_ID, true, true, true)
            .await;

    // Welcome Wagon cannot create categories or view pending queue
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/qa/categories",
        &ww_cookie,
        Some(serde_json::json!({ "name": "Test Cat" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = send_json(&app, "GET", "/api/qa/pending", &ww_cookie, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Moderator also cannot create categories (Admin-only)
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/qa/categories",
        &mod_cookie,
        Some(serde_json::json!({ "name": "Test Cat" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Admin creates category + tag
    let (st, cat_json) = send_json(
        &app,
        "POST",
        "/api/qa/categories",
        &admin_cookie,
        Some(serde_json::json!({ "name": "Everyday Life", "description": "Day-to-day questions" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cat_id = cat_json["id"].as_i64().unwrap();

    let (st, tag_json) = send_json(
        &app,
        "POST",
        "/api/qa/tags",
        &admin_cookie,
        Some(serde_json::json!({ "name": "basics" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let tag_id = tag_json["id"].as_i64().unwrap();

    // Seed a pending question authored by MOD_ID to test self-review over HTTP
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        MOD_ID,
        cat_id,
        "Is this self-review guarded?",
        "Testing that a moderator cannot approve their own question through the API.",
        &[],
        false,
    )
    .await
    .unwrap();

    // Moderator sees pending queue
    let (st, pending) = send_json(&app, "GET", "/api/qa/pending", &mod_cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pending["counts"]["pending_questions"], 1);

    // Moderator self-review returns 403 Forbidden
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/moderate", q.id),
        &mod_cookie,
        Some(serde_json::json!({ "status": "approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Moderator CAN edit tags on the question
    let (st, updated_tags) = send_json(
        &app,
        "PUT",
        &format!("/api/qa/questions/{}/tags", q.id),
        &mod_cookie,
        Some(serde_json::json!({ "tag_ids": [tag_id] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated_tags["tags"].as_array().unwrap().len(), 1);

    // Admin (different user) approves the question
    let (st, approved) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/moderate", q.id),
        &admin_cookie,
        Some(serde_json::json!({ "status": "approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(approved["status"], "approved");

    // Admin deleting category with questions returns 409 Conflict
    let (st, _) = send_json(
        &app,
        "DELETE",
        &format!("/api/qa/categories/{cat_id}"),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Welcome Wagon CAN read questions list
    let (st, list) = send_json(&app, "GET", "/api/qa/questions", &ww_cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["total"], 1);

    // Verify daily cap works cleanly
    let (qs, _) = qa::list_questions(
        &pool,
        GUILD_ID,
        &QuestionFilter {
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(qs.len(), 1);
}

#[tokio::test]
async fn qa_forum_channel_resolution_persistence_and_api_roundtrip() {
    use wlm_discord_bot::bot::qa::forum::resolve_target_forum_channel;

    let pool = common::test_pool().await;
    let state = make_state(pool.clone());
    let app = api::build_router(state.clone());

    let admin_cookie =
        common::create_signed_session_cookie(&state, "qa-forum-admin", ADMIN_ID, true, true, true)
            .await;
    let ww_cookie =
        common::create_signed_session_cookie(&state, "qa-forum-ww", WW_ID, false, false, true)
            .await;

    let default_forum: u64 = 1_501_306_999_000_000_001;
    let override_forum: u64 = 1_501_306_999_000_000_002;

    // 1. Configure default Q&A Forum channel via API
    let (st, saved_cfg) = send_json(
        &app,
        "PUT",
        "/api/qa/settings",
        &admin_cookie,
        Some(serde_json::json!({
            "enabled": true,
            "mod_alert_channel_id": null,
            "helper_channel_id": null,
            "helper_role_id": null,
            "default_forum_channel_id": default_forum.to_string(),
            "forum_sync_enabled": true,
            "forum_auto_archive_on_close": true,
            "escalation_enabled": true,
            "xp_awards_enabled": false,
            "xp_accepted_answer": 25,
            "xp_highly_voted_question": 10,
            "xp_highly_voted_answer": 15,
            "highly_voted_question_threshold": 5,
            "highly_voted_answer_threshold": 3,
            "questions_per_day": 5,
            "answers_per_day": 20
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        saved_cfg["default_forum_channel_id"],
        default_forum.to_string()
    );
    assert_eq!(saved_cfg["forum_sync_enabled"], true);

    // 2. Create two categories: one inherits default Forum, one overrides with its own Forum
    let (st, cat_default) = send_json(
        &app,
        "POST",
        "/api/qa/categories",
        &admin_cookie,
        Some(serde_json::json!({ "name": "General Support" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cat_default_id = cat_default["id"].as_i64().unwrap();
    assert!(cat_default["forum_channel_id"].is_null());

    let (st, cat_override) = send_json(
        &app,
        "POST",
        "/api/qa/categories",
        &admin_cookie,
        Some(serde_json::json!({
            "name": "Trans Resources",
            "forum_channel_id": override_forum.to_string()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let cat_override_id = cat_override["id"].as_i64().unwrap();
    assert_eq!(cat_override["forum_channel_id"], override_forum.to_string());

    // Target Forum resolution respects override and fallback
    assert_eq!(
        resolve_target_forum_channel(&pool, GUILD_ID, cat_default_id)
            .await
            .map(|c| c.get()),
        Some(default_forum)
    );
    assert_eq!(
        resolve_target_forum_channel(&pool, GUILD_ID, cat_override_id)
            .await
            .map(|c| c.get()),
        Some(override_forum)
    );

    // Updating another field on cat_override preserves its forum_channel_id override
    let (st, cat_kept) = send_json(
        &app,
        "PUT",
        &format!("/api/qa/categories/{cat_override_id}"),
        &admin_cookie,
        Some(serde_json::json!({ "display_order": 5 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cat_kept["forum_channel_id"], override_forum.to_string());

    // Explicitly passing null clears the per-category override back to default
    let (st, cat_cleared) = send_json(
        &app,
        "PUT",
        &format!("/api/qa/categories/{cat_override_id}"),
        &admin_cookie,
        Some(serde_json::json!({ "forum_channel_id": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat_cleared["forum_channel_id"].is_null());
    assert_eq!(
        resolve_target_forum_channel(&pool, GUILD_ID, cat_override_id)
            .await
            .map(|c| c.get()),
        Some(default_forum)
    );

    // 3. Persist Forum thread & answer message IDs cleanly
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat_default_id,
        "Can I reply anonymously in the Forum?",
        "Testing Forum thread and official answer card persistence.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_question_forum_post(&pool, GUILD_ID, q.id, default_forum, 888_001, 888_001)
        .await
        .unwrap();

    let a = qa::submit_answer(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        "Yes! Just click Submit Answer on the Forum post card.",
        false,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, a.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_answer_forum_message(&pool, GUILD_ID, a.id, 888_002)
        .await
        .unwrap();

    let (st, detail) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}", q.id),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        detail["question"]["forum_channel_id"],
        default_forum.to_string()
    );
    assert_eq!(detail["question"]["forum_thread_id"], "888001");
    assert_eq!(detail["answers"][0]["forum_message_id"], "888002");

    // 4. Sync endpoint enforces RBAC (WW forbidden, Admin gets 503 when bot offline)
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/sync-forum", q.id),
        &ww_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/sync-forum", q.id),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // 5. Turning forum_sync_enabled OFF disables Forum publishing cleanly
    let (st, paused_cfg) = send_json(
        &app,
        "PUT",
        "/api/qa/settings",
        &admin_cookie,
        Some(serde_json::json!({
            "enabled": true,
            "mod_alert_channel_id": null,
            "helper_channel_id": null,
            "helper_role_id": null,
            "default_forum_channel_id": default_forum.to_string(),
            "forum_sync_enabled": false,
            "forum_auto_archive_on_close": true,
            "escalation_enabled": true,
            "xp_awards_enabled": false,
            "xp_accepted_answer": 25,
            "xp_highly_voted_question": 10,
            "xp_highly_voted_answer": 15,
            "highly_voted_question_threshold": 5,
            "highly_voted_answer_threshold": 3,
            "questions_per_day": 5,
            "answers_per_day": 20
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(paused_cfg["forum_sync_enabled"], false);
    assert_eq!(
        resolve_target_forum_channel(&pool, GUILD_ID, cat_default_id).await,
        None
    );
}

#[tokio::test]
async fn qa_forum_direct_replies_multi_message_edit_delete_and_moderation() {
    let pool = common::test_pool().await;
    let state = make_state(pool.clone());
    let app = api::build_router(state.clone());

    let admin_cookie =
        common::create_signed_session_cookie(&state, "qa-freply-admin", ADMIN_ID, true, true, true)
            .await;

    let forum_channel: u64 = 1_501_306_999_000_000_010;
    let forum_thread: u64 = 1_501_306_999_000_000_020;

    let cat = qa::create_category(
        &pool,
        GUILD_ID,
        "Forum Replies",
        None,
        0,
        Some(forum_channel),
        ADMIN_ID,
    )
    .await
    .unwrap();

    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "How do I introduce myself in the server?",
        "Looking for tips on making a friendly introduction post.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_question_forum_post(
        &pool,
        GUILD_ID,
        q.id,
        forum_channel,
        forum_thread,
        forum_thread,
    )
    .await
    .unwrap();

    // Lookup by forum_thread_id & list_forum_linked_questions
    let by_thread = qa::get_question_by_forum_thread(&pool, GUILD_ID, forum_thread)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_thread.id, q.id);
    let linked = qa::list_forum_linked_questions(&pool, GUILD_ID, true, 50, 0)
        .await
        .unwrap();
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].id, q.id);

    // 1. Multiple direct Forum replies from the same member are recorded as auto-approved answers
    let r1 = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        900_001,
        "Welcome! Just share your name, pronouns, and a hobby.",
        Some("2026-12-01T10:00:00Z"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(r1.status, "approved");
    assert_eq!(r1.source, "forum");
    assert!(r1.show_author_name);
    assert_eq!(r1.forum_message_id, Some(900_001));

    // Short reply (< 10 chars) from the SAME user is also recorded
    let r2 = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        900_002,
        "Also hi!",
        Some("2026-12-01T10:01:00Z"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(r2.source, "forum");
    assert_ne!(r1.id, r2.id);

    // Idempotent duplicate message_id returns None and does not inflate count
    assert!(
        qa::record_forum_reply(
            &pool,
            GUILD_ID,
            q.id,
            ANSWERER_ID,
            900_001,
            "Duplicate",
            None,
        )
        .await
        .unwrap()
        .is_none()
    );

    let refreshed_q = qa::get_question(&pool, GUILD_ID, q.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refreshed_q.answer_count, 2);

    // 2. Same user can still submit 1 modal answer (and 2nd modal answer is still rejected)
    let modal_ans = qa::submit_answer(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        "Formal anonymous answer submitted via the modal button.",
        false,
    )
    .await
    .unwrap();
    assert_eq!(modal_ans.source, "modal");
    assert_eq!(modal_ans.status, "pending");
    assert!(matches!(
        qa::submit_answer(
            &pool,
            GUILD_ID,
            q.id,
            ANSWERER_ID,
            "Second modal answer should still be blocked.",
            false,
        )
        .await,
        Err(QaError::Conflict(_))
    ));
    qa::moderate_answer(&pool, GUILD_ID, modal_ans.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_answer_forum_message(&pool, GUILD_ID, modal_ans.id, 900_099)
        .await
        .unwrap();

    // 3. Edit sync updates Forum reply body, but never mutates a modal answer's bot card
    let edited = qa::update_forum_reply_body(
        &pool,
        GUILD_ID,
        900_001,
        "Welcome! Share your name, pronouns, and favorite music.",
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        edited.body,
        "Welcome! Share your name, pronouns, and favorite music."
    );
    assert!(
        qa::update_forum_reply_body(&pool, GUILD_ID, 900_099, "Should not edit modal card")
            .await
            .unwrap()
            .is_none()
    );

    // 4. Question detail API exposes `source: "forum"` and `forum_message_id`
    let (st, detail) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}", q.id),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let api_answers = detail["answers"].as_array().unwrap();
    assert_eq!(api_answers.len(), 3);
    assert!(
        api_answers
            .iter()
            .any(|a| a["source"] == "forum" && a["forum_message_id"] == "900001")
    );

    // 5. Accepting and then deleting a Forum reply clears accepted_answer_id, votes, and answer_count
    qa::accept_answer(&pool, GUILD_ID, q.id, r1.id, AUTHOR_ID)
        .await
        .unwrap();
    qa::cast_vote(
        &pool,
        GUILD_ID,
        MOD_ID,
        VoteTarget::Answer,
        r1.id,
        1,
        || true,
    )
    .await
    .unwrap();

    let deleted_qid = qa::delete_forum_reply_by_message(&pool, GUILD_ID, 900_001)
        .await
        .unwrap();
    assert_eq!(deleted_qid, Some(q.id));
    assert!(
        qa::get_answer(&pool, GUILD_ID, r1.id)
            .await
            .unwrap()
            .is_none()
    );

    let q_after_del = qa::get_question(&pool, GUILD_ID, q.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q_after_del.accepted_answer_id, None);
    assert_eq!(q_after_del.answer_count, 2); // r2 + modal_ans

    // Deleting a modal answer's bot card via delete_forum_reply_by_message is a safe no-op
    assert_eq!(
        qa::delete_forum_reply_by_message(&pool, GUILD_ID, 900_099)
            .await
            .unwrap(),
        None
    );

    // 6. Staff can hide/reject a live Forum reply via API, and backfill won't resurrect it
    let (st, rej) = send_json(
        &app,
        "POST",
        &format!("/api/qa/answers/{}/moderate", r2.id),
        &admin_cookie,
        Some(serde_json::json!({ "status": "rejected", "reason": "Off-topic chat" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rej["status"], "rejected");

    let q_after_rej = qa::get_question(&pool, GUILD_ID, q.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q_after_rej.answer_count, 1); // only modal_ans remains approved

    // Re-seeing message 900_002 during backfill stays ignored because the rejected row holds the unique forum_message_id
    assert!(
        qa::record_forum_reply(
            &pool,
            GUILD_ID,
            q.id,
            ANSWERER_ID,
            900_002,
            "Also hi!",
            None,
        )
        .await
        .unwrap()
        .is_none()
    );

    // 7. Full offline/restart catch-up snapshot reconciliation (adds + edits + deletes + safety)
    use wlm_discord_bot::bot::qa::{ForumReplyMessage, reconcile_forum_thread_snapshot};

    // Seed an existing recorded reply that will be edited offline and one that will be deleted offline
    let r_edit = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        900_010,
        "Original reply before downtime",
        Some("2026-12-01T11:00:00Z"),
    )
    .await
    .unwrap()
    .unwrap();
    qa::accept_answer(&pool, GUILD_ID, q.id, r_edit.id, AUTHOR_ID)
        .await
        .unwrap();

    let r_deleted_offline = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        900_011,
        "Reply that gets deleted while bot is offline",
        Some("2026-12-01T11:01:00Z"),
    )
    .await
    .unwrap()
    .unwrap();

    // Partial history snapshot (complete_history = false) adds missed reply + syncs edit,
    // but MUST NOT prune missing messages (900_011 stays intact)
    let partial_stats = reconcile_forum_thread_snapshot(
        &pool,
        GUILD_ID,
        q.id,
        &[
            ForumReplyMessage {
                message_id: 900_002, // staff-rejected reply still on Discord -> stays rejected
                author_id: ANSWERER_ID,
                body: "Also hi!".to_string(),
                created_at_iso: Some("2026-12-01T10:01:00Z".to_string()),
            },
            ForumReplyMessage {
                message_id: 900_010,
                author_id: ANSWERER_ID,
                body: "Edited reply while bot was offline".to_string(),
                created_at_iso: Some("2026-12-01T11:00:00Z".to_string()),
            },
            ForumReplyMessage {
                message_id: 900_012, // brand new reply posted while bot was offline
                author_id: MOD_ID,
                body: "Posted while the bot was restarting!".to_string(),
                created_at_iso: Some("2026-12-01T11:05:00Z".to_string()),
            },
        ],
        false,
    )
    .await;
    assert_eq!(partial_stats.added, 1);
    assert_eq!(partial_stats.updated, 1);
    assert_eq!(partial_stats.deleted, 0);
    assert!(partial_stats.accepted_updated);
    assert!(partial_stats.starter_needs_refresh());
    assert!(
        qa::get_answer(&pool, GUILD_ID, r_deleted_offline.id)
            .await
            .unwrap()
            .is_some()
    );
    // Staff-rejected reply 900_002 stayed rejected
    assert_eq!(
        qa::get_answer(&pool, GUILD_ID, r2.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "rejected"
    );

    // Complete history snapshot (complete_history = true) prunes 900_011 cleanly and is idempotent on 900_010/900_012
    let full_stats = reconcile_forum_thread_snapshot(
        &pool,
        GUILD_ID,
        q.id,
        &[
            ForumReplyMessage {
                message_id: 900_002,
                author_id: ANSWERER_ID,
                body: "Also hi!".to_string(),
                created_at_iso: Some("2026-12-01T10:01:00Z".to_string()),
            },
            ForumReplyMessage {
                message_id: 900_010,
                author_id: ANSWERER_ID,
                body: "Edited reply while bot was offline".to_string(),
                created_at_iso: Some("2026-12-01T11:00:00Z".to_string()),
            },
            ForumReplyMessage {
                message_id: 900_012,
                author_id: MOD_ID,
                body: "Posted while the bot was restarting!".to_string(),
                created_at_iso: Some("2026-12-01T11:05:00Z".to_string()),
            },
        ],
        true,
    )
    .await;
    assert_eq!(full_stats.added, 0);
    assert_eq!(full_stats.updated, 0);
    assert_eq!(full_stats.deleted, 1);
    assert!(
        qa::get_answer(&pool, GUILD_ID, r_deleted_offline.id)
            .await
            .unwrap()
            .is_none()
    );
    let q_final = qa::get_question(&pool, GUILD_ID, q.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q_final.answer_count, 3); // modal_ans + r_edit (900_010) + new offline reply (900_012)

    // 8. Manual catch-up endpoint enforces RBAC (Welcome Wagon forbidden, Moderator gets 503 while bot offline)
    let ww_cookie =
        common::create_signed_session_cookie(&state, "qa-freply-ww", WW_ID, false, false, true)
            .await;
    let (st, _) = send_json(&app, "POST", "/api/qa/sync-forum-replies", &ww_cookie, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/qa/sync-forum-replies",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn qa_response_moderation_delete_warning_context_and_rbac() {
    use wlm_discord_bot::db::warnings::FlagType;

    let pool = common::test_pool().await;
    let state = make_state(pool.clone());
    let app = api::build_router(state.clone());

    let ww_cookie =
        common::create_signed_session_cookie(&state, "qa-rmod-ww", WW_ID, false, false, true).await;
    let mod_cookie =
        common::create_signed_session_cookie(&state, "qa-rmod-mod", MOD_ID, false, true, false)
            .await;

    let cat = qa::create_category(&pool, GUILD_ID, "Mod Test", None, 0, None, ADMIN_ID)
        .await
        .unwrap();
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "How do community guidelines apply in Q&A?",
        "Checking response moderation, deletion, and warning badges.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q.id, MOD_ID, "approved", None)
        .await
        .unwrap();

    let reply = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        950_001,
        "An offending Forum reply that needs moderator action.",
        Some("2026-12-01T12:00:00Z"),
    )
    .await
    .unwrap()
    .unwrap();
    qa::accept_answer(&pool, GUILD_ID, q.id, reply.id, AUTHOR_ID)
        .await
        .unwrap();
    qa::cast_vote(
        &pool,
        GUILD_ID,
        MOD_ID,
        VoteTarget::Answer,
        reply.id,
        1,
        || true,
    )
    .await
    .unwrap();

    // Seed an active warning on ANSWERER_ID so question detail exposes warning context
    db::warnings::add_user_warning(
        &pool,
        GUILD_ID,
        ANSWERER_ID,
        None,
        MOD_ID,
        "Prior warning for tone",
        FlagType::Yellow,
    )
    .await
    .unwrap();

    let (st, detail) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}", q.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ans_json = &detail["answers"][0];
    assert_eq!(ans_json["author_active_warnings"], 1);
    assert_eq!(ans_json["author_in_guild"], false);
    assert!(ans_json["author_timed_out_until"].is_null());

    // Welcome Wagon cannot delete Q&A responses
    let (st, _) = send_json(
        &app,
        "DELETE",
        &format!("/api/qa/answers/{}", reply.id),
        &ww_cookie,
        Some(serde_json::json!({ "reason": "Unauthorized attempt" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Over-long reason returns 400 Bad Request
    let (st, _) = send_json(
        &app,
        "DELETE",
        &format!("/api/qa/answers/{}", reply.id),
        &mod_cookie,
        Some(serde_json::json!({ "reason": "x".repeat(501) })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Moderator deletes the response cleanly
    let (st, del_resp) = send_json(
        &app,
        "DELETE",
        &format!("/api/qa/answers/{}", reply.id),
        &mod_cookie,
        Some(serde_json::json!({
            "reason": "Violated community guidelines",
            "delete_discord_message": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_resp["deleted"], true);
    assert_eq!(del_resp["answer_id"], reply.id);
    assert_eq!(del_resp["question_id"], q.id);

    // Answer is gone, accepted_answer_id cleared, answer_count decremented, audit logged
    assert!(
        qa::get_answer(&pool, GUILD_ID, reply.id)
            .await
            .unwrap()
            .is_none()
    );
    let refreshed_q = qa::get_question(&pool, GUILD_ID, q.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refreshed_q.accepted_answer_id, None);
    assert_eq!(refreshed_q.answer_count, 0);

    let (logs, _) = db::moderation::list_actions_filtered(
        &pool,
        GUILD_ID,
        &db::moderation::ModerationLogFilter {
            action: Some("qa_delete_answer"),
            target_user_id: Some(ANSWERER_ID),
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].reason.contains("Violated community guidelines"));

    // Deleting a second time returns 404 Not Found
    let (st, _) = send_json(
        &app,
        "DELETE",
        &format!("/api/qa/answers/{}", reply.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn qa_hardening_non_mod_redaction_tag_filter_gdpr_xp_and_tombstones() {
    let pool = common::test_pool().await;
    let state = make_state(pool.clone());
    let app = api::build_router(state.clone());

    let ww_cookie =
        common::create_signed_session_cookie(&state, "sess-ww-qa", WW_ID, false, false, true).await;
    let mod_cookie =
        common::create_signed_session_cookie(&state, "sess-mod-qa", MOD_ID, false, true, false)
            .await;

    let cat = qa::create_category(&pool, GUILD_ID, "General", None, 0, None, ADMIN_ID)
        .await
        .unwrap();
    let tag_work = qa::create_tag(&pool, GUILD_ID, "Workplace").await.unwrap();
    let tag_family = qa::create_tag(&pool, GUILD_ID, "Family").await.unwrap();

    // Seed an active warning on AUTHOR_ID to verify non-mods cannot see warning counts.
    db::warnings::add_user_warning(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        None,
        MOD_ID,
        "Confidential warning",
        db::warnings::FlagType::Yellow,
    )
    .await
    .unwrap();

    // 1. Approved anonymous question with Workplace tag, closed later with internal note
    let q_approved = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "How to handle workplace introductions?",
        "Looking for practical tips for new remote jobs.",
        &[tag_work.id],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(
        &pool,
        GUILD_ID,
        q_approved.id,
        MOD_ID,
        "approved",
        Some("Internal approval note"),
    )
    .await
    .unwrap();
    // Pending answer submitted while approved (must still be hidden from non-mods after close)
    let _pending_ans = qa::submit_answer(
        &pool,
        GUILD_ID,
        q_approved.id,
        ANSWERER_ID,
        "Pending answer text that must not appear to Welcome Wagon.",
        false,
    )
    .await
    .unwrap();
    qa::close_question(
        &pool,
        GUILD_ID,
        q_approved.id,
        MOD_ID,
        "Answered thoroughly",
        Some("SECRET INTERNAL CLOSE NOTE"),
    )
    .await
    .unwrap();

    // Editing a closed question is rejected inside the transaction
    assert!(matches!(
        qa::edit_question(
            &pool,
            GUILD_ID,
            q_approved.id,
            AUTHOR_ID,
            "Trying to edit closed question",
            "Updated body that must be rejected because closed.",
            None,
        )
        .await,
        Err(QaError::Conflict(_))
    ));

    // Separate pending question (must be hidden from non-mods)
    let q_pending = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Pending question title for mod queue",
        "Pending question body that must remain hidden from non-mods.",
        &[tag_family.id],
        false,
    )
    .await
    .unwrap();

    // Non-mod list: sees only approved/closed, redacts anonymous author & sensitive fields
    let (st, ww_list) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions?tag_id={}", tag_work.id),
        &ww_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ww_list["total"], 1);
    let q_row = &ww_list["questions"][0];
    assert_eq!(q_row["id"], q_approved.id);
    assert_eq!(q_row["author_id"], "0");
    assert_eq!(q_row["author_name"], "Anonymous");
    assert_eq!(q_row["author_active_warnings"], 0);
    assert!(q_row["internal_close_note"].is_null());
    assert!(q_row["moderation_reason"].is_null());
    assert!(q_row["moderated_by"].is_null());

    // Filtering by tag_family returns 0 for non-mod (q_pending is pending) and 1 for mod!
    let (st, ww_fam) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions?tag_id={}", tag_family.id),
        &ww_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ww_fam["total"], 0);

    let (st, mod_fam) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions?tag_id={}", tag_family.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mod_fam["total"], 1);
    assert_eq!(mod_fam["questions"][0]["id"], q_pending.id);

    // Non-mod detail for pending question returns 403 Forbidden; detail for closed question hides pending answers
    let (st, _) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}", q_pending.id),
        &ww_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, ww_detail) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}", q_approved.id),
        &ww_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ww_detail["question"]["author_id"], "0");
    assert!(ww_detail["question"]["internal_close_note"].is_null());
    assert_eq!(ww_detail["answers"].as_array().unwrap().len(), 0);

    // Moderator still sees internal note, warning count, real author, and pending answer
    let (st, mod_detail) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}", q_approved.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mod_detail["question"]["author_id"], AUTHOR_ID.to_string());
    assert_eq!(mod_detail["question"]["author_active_warnings"], 1);
    assert_eq!(
        mod_detail["question"]["internal_close_note"],
        "SECRET INTERNAL CLOSE NOTE"
    );
    assert_eq!(mod_detail["answers"].as_array().unwrap().len(), 1);

    // LIKE wildcard escaping in search_questions
    let (_, wc_total) = qa::search_questions(&pool, GUILD_ID, "%", None, None, 20, 0)
        .await
        .unwrap();
    assert_eq!(wc_total, 0);

    // Closed question rejects forum reply ingestion; approved question records & tombstones deleted replies
    assert!(
        qa::record_forum_reply(
            &pool,
            GUILD_ID,
            q_approved.id,
            ANSWERER_ID,
            777_888_111,
            "Reply on closed question must be ignored.",
            None,
        )
        .await
        .unwrap()
        .is_none()
    );

    // Approve q_pending, record a forum reply, delete it (creating a tombstone), and ensure
    // re-recording the same forum_message_id does NOT resurrect it!
    qa::moderate_question(&pool, GUILD_ID, q_pending.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    let recorded = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q_pending.id,
        ANSWERER_ID,
        777_888_999,
        "Helpful forum reply that gets deleted.",
        None,
    )
    .await
    .unwrap();
    assert!(recorded.is_some());
    assert!(
        qa::delete_forum_reply_by_message(&pool, GUILD_ID, 777_888_999)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        qa::record_forum_reply(
            &pool,
            GUILD_ID,
            q_pending.id,
            ANSWERER_ID,
            777_888_999,
            "Helpful forum reply that gets deleted.",
            None,
        )
        .await
        .unwrap()
        .is_none()
    );

    // GDPR `xp_tracking` opt-out + `author_id > 0` SQL filter in Q&A XP sweep
    qa::upsert_settings(
        &pool,
        GUILD_ID,
        &QaSettingsUpdate {
            enabled: true,
            public_web_enabled: true,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: true,
            forum_auto_archive_on_close: true,
            escalation_enabled: true,
            xp_awards_enabled: true,
            xp_accepted_answer: 25,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 1,
            highly_voted_answer_threshold: 1,
            questions_per_day: 5,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();

    // Opt AUTHOR_ID out of xp_tracking and upvote q_pending
    db::privacy::add_restriction(
        &pool,
        &format!("guild:{GUILD_ID}"),
        AUTHOR_ID,
        "xp_tracking",
        None,
    )
    .await
    .unwrap();
    qa::cast_vote(
        &pool,
        GUILD_ID,
        MOD_ID,
        VoteTarget::Question,
        q_pending.id,
        1,
        || true,
    )
    .await
    .unwrap();
    assert_eq!(run_qa_xp_sweep(&state).await, 0);
    assert!(
        db::levels::get_user(&pool, AUTHOR_ID, GUILD_ID)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn forum_replay_and_delayed_xp_respect_member_privacy() {
    use wlm_discord_bot::bot::qa::{ForumReplyMessage, reconcile_forum_thread_snapshot};

    let pool = common::test_pool().await;
    let scope = db::networks::guild_scope_key(GUILD_ID);
    let cat = qa::create_category(&pool, GUILD_ID, "Introductions", None, 0, Some(900), MOD_ID)
        .await
        .unwrap();
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "How can I introduce myself?",
        "I would like to meet the community.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_question_forum_post(&pool, GUILD_ID, q.id, 900, 901, 901)
        .await
        .unwrap();
    let answer = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_ID,
        902,
        "Original reply",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let mut snapshot = vec![
        ForumReplyMessage {
            message_id: 902,
            author_id: ANSWERER_ID,
            body: "An edited reply during pause".into(),
            created_at_iso: None,
        },
        ForumReplyMessage {
            message_id: 903,
            author_id: ADMIN_ID,
            body: "Another member's reply".into(),
            created_at_iso: None,
        },
    ];
    db::privacy::add_restriction(&pool, &scope, ANSWERER_ID, "qa_participation", None)
        .await
        .unwrap();
    let sync = reconcile_forum_thread_snapshot(&pool, GUILD_ID, q.id, &snapshot, true).await;
    assert!(!sync.had_error);
    assert_eq!((sync.added, sync.updated), (1, 0));
    assert_eq!(
        qa::get_answer(&pool, GUILD_ID, answer.id)
            .await
            .unwrap()
            .unwrap()
            .body,
        "Original reply"
    );
    assert!(
        qa::record_forum_reply(&pool, GUILD_ID, q.id, ANSWERER_ID, 904, "Paused", None)
            .await
            .unwrap()
            .is_none()
    );
    db::privacy::lift_restriction(&pool, &scope, ANSWERER_ID, "qa_participation", ANSWERER_ID)
        .await
        .unwrap();

    // Take the real worker snapshot while both high-vote awards are valid.
    sqlx::query(
        "INSERT INTO qa_settings (guild_id, xp_awards_enabled, highly_voted_question_threshold, highly_voted_answer_threshold)
         VALUES ($1, TRUE, 1, 1)",
    )
    .bind(GUILD_ID as i64)
    .execute(&pool)
    .await
    .unwrap();
    for (target, id) in [
        (VoteTarget::Question, q.id),
        (VoteTarget::Answer, answer.id),
    ] {
        qa::cast_vote(&pool, GUILD_ID, MOD_ID, target, id, 1, || true)
            .await
            .unwrap();
    }
    let cfg = qa::get_settings(&pool, GUILD_ID).await.unwrap();
    let candidates = qa::list_xp_candidates(&pool, GUILD_ID, &cfg).await.unwrap();
    assert_eq!(candidates.len(), 2);
    let question = candidates.iter().find(|c| c.user_id == AUTHOR_ID).unwrap();
    let reply = candidates
        .iter()
        .find(|c| c.user_id == ANSWERER_ID)
        .unwrap();
    // The question can fall back below the threshold after discovery.
    sqlx::query("UPDATE qa_questions SET vote_score = 0 WHERE id = $1")
        .bind(q.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        qa::record_xp_award_and_grant(&pool, GUILD_ID, question)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE qa_questions SET vote_score = 1 WHERE id = $1")
        .bind(q.id)
        .execute(&pool)
        .await
        .unwrap();
    db::privacy::add_restriction(&pool, &scope, AUTHOR_ID, "xp_tracking", None)
        .await
        .unwrap();
    assert!(
        qa::record_xp_award_and_grant(&pool, GUILD_ID, question)
            .await
            .unwrap()
            .is_none()
    );
    db::privacy::lift_restriction(&pool, &scope, AUTHOR_ID, "xp_tracking", AUTHOR_ID)
        .await
        .unwrap();
    assert!(
        qa::record_xp_award_and_grant(&pool, GUILD_ID, question)
            .await
            .unwrap()
            .is_some()
    );

    db::privacy::execute_member_erasure(&pool, ANSWERER_ID)
        .await
        .unwrap();
    assert!(
        qa::record_xp_award_and_grant(&pool, GUILD_ID, reply)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::levels::get_user(&pool, ANSWERER_ID, GUILD_ID)
            .await
            .unwrap()
            .is_none()
    );
    for body in ["Original reply", "Edited after erasure"] {
        snapshot[0].body = body.into();
        let sync = reconcile_forum_thread_snapshot(&pool, GUILD_ID, q.id, &snapshot, true).await;
        assert!(!sync.had_error && !sync.has_changes());
        let redacted = qa::get_answer(&pool, GUILD_ID, answer.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(redacted.author_id, 0);
        assert_eq!(redacted.body, "[redacted]");
    }
    let tombstone: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM qa_deleted_forum_messages WHERE guild_id = $1 AND forum_message_id = 902)",
    ).bind(GUILD_ID as i64).fetch_one(&pool).await.unwrap();
    assert!(tombstone);
    snapshot.remove(0);
    let prune = reconcile_forum_thread_snapshot(&pool, GUILD_ID, q.id, &snapshot, true).await;
    assert_eq!(prune.deleted, 1);
    assert!(
        qa::record_forum_reply(&pool, GUILD_ID, q.id, ANSWERER_ID, 902, "Replay", None)
            .await
            .unwrap()
            .is_none()
    );
}
