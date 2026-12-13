mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::ask_mod::cards as ask_mod_cards;
use wlm_discord_bot::bot::ask_mod::modals as ask_mod_modals;
use wlm_discord_bot::bot::suggestions::cards as sug_cards;
use wlm_discord_bot::bot::suggestions::modals as sug_modals;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db::ask_mod::{
    self, AskModAttachment, AskModError, AskModFilter, AskModSettingsUpdate, NewAskModInquiry,
    NewAskModMessage,
};
use wlm_discord_bot::db::suggestions::{
    self, SuggestionError, SuggestionFilter, SuggestionSettingsUpdate, SuggestionSort, VoteAction,
};
use wlm_discord_bot::state::AppState;

const GUILD_ID: u64 = 999_042;
const AUTHOR_ID: u64 = 10_101;
const VOTER_A: u64 = 10_102;
const VOTER_B: u64 = 10_103;
const MOD_ID: u64 = 20_101;
const ADMIN_ID: u64 = 30_101;
const WW_ID: u64 = 40_101;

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

fn assert_no_null_fields(val: &serde_json::Value) {
    match val {
        serde_json::Value::Object(map) => {
            for (k, child) in map {
                assert!(
                    !child.is_null(),
                    "Discord rejects null modal field `{k}`; got: {val}"
                );
                assert_no_null_fields(child);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                assert_no_null_fields(item);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn suggestion_box_full_lifecycle_voting_anonymity_and_rate_limits() {
    let pool = common::test_pool().await;

    // Default settings: enabled, pre-approval ON, anonymous allowed
    let cfg = suggestions::get_settings(&pool, GUILD_ID).await.unwrap();
    assert!(cfg.enabled);
    assert!(cfg.require_approval);
    assert!(cfg.allow_anonymous);

    // Validation rejects short title/body and invalid category
    assert!(matches!(
        suggestions::submit_suggestion(
            &pool,
            GUILD_ID,
            AUTHOR_ID,
            "invalid_cat",
            "Valid title here",
            "Long enough suggestion body text.",
            false
        )
        .await,
        Err(SuggestionError::Validation(_))
    ));
    assert!(matches!(
        suggestions::submit_suggestion(
            &pool,
            GUILD_ID,
            AUTHOR_ID,
            "events",
            "Hi",
            "Long enough suggestion body text.",
            false
        )
        .await,
        Err(SuggestionError::Validation(_))
    ));

    // Submit suggestion anonymously (default)
    let pending = suggestions::submit_suggestion(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        "events",
        "Monthly Cozy Book Club",
        "Let's host a monthly community book club voice hangout with text discussion channels!",
        false,
    )
    .await
    .unwrap();
    assert_eq!(pending.status, "pending");
    assert!(!pending.show_author_name);

    // Self-review is blocked
    assert!(matches!(
        suggestions::moderate_suggestion(&pool, GUILD_ID, pending.id, AUTHOR_ID, true, None).await,
        Err(SuggestionError::Forbidden(_))
    ));

    // Cannot vote while pending
    assert!(matches!(
        suggestions::cast_vote(&pool, GUILD_ID, pending.id, VOTER_A, 1).await,
        Err(SuggestionError::Conflict(_))
    ));

    // Moderator approves -> becomes open
    let open = suggestions::moderate_suggestion(&pool, GUILD_ID, pending.id, MOD_ID, true, None)
        .await
        .unwrap();
    assert_eq!(open.status, "open");
    assert_eq!(open.moderated_by, Some(MOD_ID as i64));

    // Author cannot vote on own suggestion
    assert!(matches!(
        suggestions::cast_vote(&pool, GUILD_ID, open.id, AUTHOR_ID, 1).await,
        Err(SuggestionError::Forbidden(_))
    ));

    // Voting add, switch, toggle off
    let v1 = suggestions::cast_vote(&pool, GUILD_ID, open.id, VOTER_A, 1)
        .await
        .unwrap();
    assert_eq!(v1.action, VoteAction::Added);
    assert_eq!(v1.suggestion.upvotes, 1);
    assert_eq!(v1.suggestion.downvotes, 0);
    assert_eq!(v1.suggestion.vote_score, 1);

    let v2 = suggestions::cast_vote(&pool, GUILD_ID, open.id, VOTER_B, -1)
        .await
        .unwrap();
    assert_eq!(v2.action, VoteAction::Added);
    assert_eq!(v2.suggestion.upvotes, 1);
    assert_eq!(v2.suggestion.downvotes, 1);
    assert_eq!(v2.suggestion.vote_score, 0);

    let v3 = suggestions::cast_vote(&pool, GUILD_ID, open.id, VOTER_B, 1)
        .await
        .unwrap();
    assert_eq!(v3.action, VoteAction::Switched);
    assert_eq!(v3.suggestion.upvotes, 2);
    assert_eq!(v3.suggestion.downvotes, 0);
    assert_eq!(v3.suggestion.vote_score, 2);

    let v4 = suggestions::cast_vote(&pool, GUILD_ID, open.id, VOTER_A, 1)
        .await
        .unwrap();
    assert_eq!(v4.action, VoteAction::Removed);
    assert_eq!(v4.viewer_vote, None);
    assert_eq!(v4.suggestion.upvotes, 1);
    assert_eq!(v4.suggestion.vote_score, 1);

    // Author visibility toggle
    let named = suggestions::set_author_visibility(&pool, GUILD_ID, open.id, AUTHOR_ID, true)
        .await
        .unwrap();
    assert!(named.show_author_name);

    // Status update with public staff response + private internal note
    let planned = suggestions::update_suggestion_status(
        &pool,
        GUILD_ID,
        open.id,
        MOD_ID,
        "planned",
        Some(Some("We love this idea — targeting next month!")),
        Some(Some("Coordinate with events lead.")),
    )
    .await
    .unwrap();
    assert_eq!(planned.status, "planned");
    assert_eq!(
        planned.staff_response.as_deref(),
        Some("We love this idea — targeting next month!")
    );
    assert_eq!(
        planned.internal_note.as_deref(),
        Some("Coordinate with events lead.")
    );

    // Transition to implemented closes voting
    let implemented = suggestions::update_suggestion_status(
        &pool,
        GUILD_ID,
        open.id,
        MOD_ID,
        "implemented",
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(implemented.status, "implemented");
    assert!(matches!(
        suggestions::cast_vote(&pool, GUILD_ID, open.id, VOTER_A, 1).await,
        Err(SuggestionError::Conflict(_))
    ));

    // Turn off pre-approval & anonymity, set daily limit to 2
    suggestions::upsert_settings(
        &pool,
        GUILD_ID,
        &SuggestionSettingsUpdate {
            enabled: true,
            require_approval: false,
            board_channel_id: Some(777_001),
            mod_alert_channel_id: Some(777_002),
            auto_create_discussion_thread: true,
            allow_anonymous: false,
            suggestions_per_day: 2,
        },
    )
    .await
    .unwrap();

    // Auto-publishes as open and forces show_author_name = true when allow_anonymous = false
    let auto_open = suggestions::submit_suggestion(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        "bot",
        "Add reminder polls for game night",
        "A quick reaction poll every Friday would help everyone pick a game.",
        false,
    )
    .await
    .unwrap();
    assert_eq!(auto_open.status, "open");
    assert!(auto_open.show_author_name);

    // Third submission in 24h hits rate limit (2/day)
    assert!(matches!(
        suggestions::submit_suggestion(
            &pool,
            GUILD_ID,
            AUTHOR_ID,
            "general",
            "Third suggestion today",
            "Should be rate limited because daily cap is 2.",
            true
        )
        .await,
        Err(SuggestionError::RateLimited(_))
    ));

    // Full-text search + counts
    let (found, total) = suggestions::list_suggestions(
        &pool,
        GUILD_ID,
        &SuggestionFilter {
            search: Some("book club"),
            sort: Some(SuggestionSort::TopVoted),
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(found[0].id, open.id);

    let counts = suggestions::count_by_status(&pool, GUILD_ID).await.unwrap();
    assert_eq!(counts.implemented, 1);
    assert_eq!(counts.open, 1);
    assert_eq!(counts.total, 2);
}

#[tokio::test]
async fn ask_a_mod_full_lifecycle_limits_transcript_and_search() {
    let pool = common::test_pool().await;

    // Fails before parent_channel_id is configured
    assert!(matches!(
        ask_mod::check_can_open_inquiry(&pool, GUILD_ID, AUTHOR_ID).await,
        Err(AskModError::Conflict(_))
    ));

    // Configure Ask a Mod with max 1 open per user and 0m cooldown
    let cfg = ask_mod::upsert_settings(
        &pool,
        GUILD_ID,
        &AskModSettingsUpdate {
            enabled: true,
            parent_channel_id: Some(888_001),
            staff_alert_channel_id: Some(888_002),
            ping_role_ids: vec!["555001".to_string()],
            max_open_per_user: 1,
            cooldown_minutes: 0,
            auto_archive_minutes: 4320,
            welcome_message: Some("Welcome! A mod will reply shortly.".to_string()),
            dm_on_close: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(cfg.parsed_ping_role_ids(), vec![555_001]);

    // Pre-flight passes now
    ask_mod::check_can_open_inquiry(&pool, GUILD_ID, AUTHOR_ID)
        .await
        .unwrap();

    // Create inquiry
    let inq = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_ID,
            author_id: AUTHOR_ID,
            author_name: "Alex",
            topic: "rule_clarification",
            subject: "Can I share my indie art shop?",
            initial_message: "Hi mods! I wanted to check if sharing a link in #art-showcase is allowed.",
            parent_channel_id: 888_001,
            thread_id: 999_1001,
            starter_message_id: Some(999_2001),
        },
    )
    .await
    .unwrap();
    assert_eq!(inq.status, "open");
    assert_eq!(inq.message_count, 1);

    // Max open per user (1) blocks opening a second active thread
    assert!(matches!(
        ask_mod::check_can_open_inquiry(&pool, GUILD_ID, AUTHOR_ID).await,
        Err(AskModError::RateLimited(_))
    ));

    // Counts show 1 open, 1 active, 1 awaiting staff
    let counts = ask_mod::count_inquiries(&pool, GUILD_ID).await.unwrap();
    assert_eq!(counts.open, 1);
    assert_eq!(counts.active, 1);
    assert_eq!(counts.awaiting_staff, 1);

    // Record member follow-up message (with attachment) + idempotent duplicate check
    let m1 = ask_mod::record_message(
        &pool,
        &NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_ID,
            discord_message_id: Some(500_001),
            author_id: AUTHOR_ID,
            author_name: "Alex",
            is_staff: false,
            via_dashboard: false,
            content: "Here is a screenshot of my portfolio.",
            attachments: vec![AskModAttachment {
                filename: "portfolio.png".to_string(),
                url: "https://cdn.discordapp.com/attachments/1/2/portfolio.png".to_string(),
            }],
        },
    )
    .await
    .unwrap();
    assert!(m1.is_some());

    // Duplicate Discord message ID is safely ignored
    let dup = ask_mod::record_message(
        &pool,
        &NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_ID,
            discord_message_id: Some(500_001),
            author_id: AUTHOR_ID,
            author_name: "Alex",
            is_staff: false,
            via_dashboard: false,
            content: "Duplicate",
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    assert!(dup.is_none());

    // Edit & soft-delete sync
    assert!(
        ask_mod::update_recorded_message(&pool, GUILD_ID, 500_001, "Updated portfolio message")
            .await
            .unwrap()
    );

    // Staff claims and replies
    let claimed = ask_mod::claim_inquiry(&pool, GUILD_ID, inq.id, Some(MOD_ID), None)
        .await
        .unwrap();
    assert_eq!(claimed.status, "claimed");
    assert_eq!(claimed.claimed_by, Some(MOD_ID as i64));

    let _staff_reply = ask_mod::record_message(
        &pool,
        &NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_ID,
            discord_message_id: Some(500_002),
            author_id: MOD_ID,
            author_name: "ModSam",
            is_staff: true,
            via_dashboard: true,
            content: "Yes, personal art shops are welcome in #art-showcase!",
            attachments: vec![],
        },
    )
    .await
    .unwrap()
    .unwrap();

    // After staff reply, awaiting_staff drops to 0
    let counts_after_reply = ask_mod::count_inquiries(&pool, GUILD_ID).await.unwrap();
    assert_eq!(counts_after_reply.claimed, 1);
    assert_eq!(counts_after_reply.awaiting_staff, 0);

    // Retain only a marker for a Discord-deleted message.
    assert_eq!(
        ask_mod::mark_recorded_messages_deleted(&pool, GUILD_ID, &[500_001])
            .await
            .unwrap(),
        1
    );
    let (msgs, total_msgs) = ask_mod::list_messages(&pool, GUILD_ID, inq.id, 50, 0)
        .await
        .unwrap();
    assert_eq!(total_msgs, 3);
    assert_eq!(msgs[1].content, "[redacted]");
    assert_eq!(msgs[1].attachments_json, "[]");
    assert_eq!(msgs[1].author_id, 0);
    assert!(
        !ask_mod::update_recorded_message(&pool, GUILD_ID, 500_001, "Late edit")
            .await
            .unwrap()
    );
    assert!(msgs[1].edited_at.is_some());
    assert!(msgs[1].deleted_at.is_some());
    assert!(msgs[2].is_staff && msgs[2].via_dashboard);

    // Close inquiry -> frees up user's open slot
    let closed = ask_mod::close_inquiry(
        &pool,
        GUILD_ID,
        inq.id,
        MOD_ID,
        true,
        Some("Answered question about #art-showcase."),
    )
    .await
    .unwrap();
    assert_eq!(closed.status, "resolved");

    ask_mod::check_can_open_inquiry(&pool, GUILD_ID, AUTHOR_ID)
        .await
        .unwrap();

    // Reopen returns to claimed (since claimed_by was set)
    let reopened = ask_mod::reopen_inquiry(&pool, GUILD_ID, inq.id)
        .await
        .unwrap();
    assert_eq!(reopened.status, "claimed");

    // Search works
    let (found, total) = ask_mod::list_inquiries(
        &pool,
        GUILD_ID,
        &AskModFilter {
            search: Some("indie art"),
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(found[0].id, inq.id);
}

#[tokio::test]
async fn suggestions_and_ask_mod_api_rbac_csrf_and_endpoints() {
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

    // Seed 1 pending suggestion and 1 active Ask a Mod inquiry
    let sug = suggestions::submit_suggestion(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        "channels",
        "Add a gardening channel",
        "Lots of members share plant photos and tips — a dedicated channel would be awesome.",
        false,
    )
    .await
    .unwrap();
    suggestions::update_internal_note(&pool, GUILD_ID, sug.id, Some("Confidential mod note"))
        .await
        .unwrap();

    let inq = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_ID,
            author_id: AUTHOR_ID,
            author_name: "Casey",
            topic: "question",
            subject: "Private pronoun question",
            initial_message: "Could a mod help me understand the nickname policy?",
            parent_channel_id: 888_001,
            thread_id: 999_3001,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();

    // 1. Unauthenticated blocked
    let (st, _) = send_json(&app, "GET", "/api/suggestions", "", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = send_json(&app, "GET", "/api/ask-mod/inquiries", "", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. CSRF protection blocks mutating request without X-Requested-With
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/suggestions/{}/moderate", sug.id))
                .header(header::COOKIE, &mod_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"approve":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 3. Welcome Wagon RBAC:
    // - Cannot read unapproved (pending) suggestions
    let (st, _) = send_json(
        &app,
        "GET",
        &format!("/api/suggestions/{}", sug.id),
        &ww_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, ww_list) = send_json(&app, "GET", "/api/suggestions", &ww_cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ww_list["total"], 0);
    assert_eq!(ww_list["counts"]["pending"], 0);

    // - Cannot moderate suggestions
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/suggestions/{}/moderate", sug.id),
        &ww_cookie,
        Some(serde_json::json!({ "approve": true })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // - Cannot access Ask a Mod inquiries or settings (Moderator+ only)
    let (st, _) = send_json(&app, "GET", "/api/ask-mod/inquiries", &ww_cookie, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(&app, "GET", "/api/ask-mod/settings", &ww_cookie, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // - Overview hides moderation queue counts (pending_suggestions_count & active_ask_mod_count) from non-mod WW staff (`SEC-07`)
    let (st, ov_ww) = send_json(&app, "GET", "/api/overview", &ww_cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov_ww["pending_suggestions_count"], 0);
    assert_eq!(ov_ww["active_ask_mod_count"], 0);

    // 4. Moderator RBAC & workflows:
    // - Overview shows both counts
    let (st, ov_mod) = send_json(&app, "GET", "/api/overview", &mod_cookie, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov_mod["pending_suggestions_count"], 1);
    assert_eq!(ov_mod["active_ask_mod_count"], 1);

    // - Sees internal_note on suggestion detail
    let (st, detail) = send_json(
        &app,
        "GET",
        &format!("/api/suggestions/{}", sug.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["internal_note"], "Confidential mod note");

    // - Approves suggestion & updates status to planned
    let (st, approved) = send_json(
        &app,
        "POST",
        &format!("/api/suggestions/{}/moderate", sug.id),
        &mod_cookie,
        Some(serde_json::json!({ "approve": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(approved.get("board_synced").is_some());

    // - Once approved, Welcome Wagon can read it, but internal_note, moderated_by, and
    //   anonymous author identity remain strictly redacted!
    let (st, ww_approved) = send_json(
        &app,
        "GET",
        &format!("/api/suggestions/{}", sug.id),
        &ww_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ww_approved["internal_note"].is_null());
    assert!(ww_approved["moderated_by"].is_null());
    assert_eq!(ww_approved["author_id"], "0");
    assert_eq!(ww_approved["author_name"], "Anonymous");
    assert_eq!(approved["status"], "open");

    let (st, updated) = send_json(
        &app,
        "POST",
        &format!("/api/suggestions/{}/status", sug.id),
        &mod_cookie,
        Some(serde_json::json!({
            "status": "planned",
            "staff_response": "Adding this channel next week!",
            "notify_author": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated["status"], "planned");
    assert_eq!(updated["staff_response"], "Adding this channel next week!");

    // - Cannot edit settings (Admin only)
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/suggestions/settings",
        &mod_cookie,
        Some(serde_json::json!({
            "enabled": true,
            "require_approval": false,
            "suggestions_per_day": 5
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &mod_cookie,
        Some(serde_json::json!({
            "enabled": true,
            "max_open_per_user": 2,
            "cooldown_minutes": 5,
            "auto_archive_minutes": 4320
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // - Can list, view detail, claim, save internal note, close, and reopen Ask a Mod inquiry
    let (st, inq_list) = send_json(
        &app,
        "GET",
        "/api/ask-mod/inquiries?status=active",
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inq_list["total"], 1);
    assert_eq!(inq_list["inquiries"][0]["awaiting_staff"], true);

    let (st, inq_det) = send_json(
        &app,
        "GET",
        &format!("/api/ask-mod/inquiries/{}", inq.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inq_det["messages_total"], 1);

    let (st, claimed) = send_json(
        &app,
        "POST",
        &format!("/api/ask-mod/inquiries/{}/claim", inq.id),
        &mod_cookie,
        Some(serde_json::json!({ "claim": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(claimed["status"], "claimed");

    // Reply returns 503 cleanly when bot is offline in test harness
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/ask-mod/inquiries/{}/reply", inq.id),
        &mod_cookie,
        Some(serde_json::json!({ "content": "Hello from dashboard!" })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    let (st, noted) = send_json(
        &app,
        "PUT",
        &format!("/api/ask-mod/inquiries/{}/note", inq.id),
        &mod_cookie,
        Some(serde_json::json!({ "internal_note": "Checked member history." })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(noted["internal_note"], "Checked member history.");

    let (st, closed) = send_json(
        &app,
        "POST",
        &format!("/api/ask-mod/inquiries/{}/close", inq.id),
        &mod_cookie,
        Some(serde_json::json!({ "resolved": true, "summary": "Explained pronoun policy." })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(closed["status"], "resolved");

    let (st, reopened) = send_json(
        &app,
        "POST",
        &format!("/api/ask-mod/inquiries/{}/reopen", inq.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reopened["status"], "claimed");

    // 5. Admin can update settings & delete suggestions
    let (st, saved_sug_cfg) = send_json(
        &app,
        "PUT",
        "/api/suggestions/settings",
        &admin_cookie,
        Some(serde_json::json!({
            "enabled": true,
            "require_approval": true,
            "board_channel_id": "111222333444",
            "mod_alert_channel_id": "111222333555",
            "auto_create_discussion_thread": true,
            "allow_anonymous": true,
            "suggestions_per_day": 8
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved_sug_cfg["board_channel_id"], "111222333444");
    assert_eq!(saved_sug_cfg["suggestions_per_day"], 8);

    let (st, saved_ask_cfg) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(serde_json::json!({
            "enabled": true,
            "parent_channel_id": "222333444555",
            "staff_alert_channel_id": "222333444666",
            "ping_role_ids": ["999888777666"],
            "max_open_per_user": 3,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "welcome_message": "Hi there!",
            "dm_on_close": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved_ask_cfg["parent_channel_id"], "222333444555");
    assert_eq!(
        saved_ask_cfg["ping_role_ids_list"],
        serde_json::json!(["999888777666"])
    );

    // Panel setup endpoints return 503 when bot is disconnected
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/actions/setup-suggestion-panel",
        &admin_cookie,
        Some(serde_json::json!({ "channel_id": "111222333444" })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/actions/setup-ask-mod-panel",
        &admin_cookie,
        Some(serde_json::json!({ "channel_id": "222333444555" })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // Delete suggestion
    let (st, del_res) = send_json(
        &app,
        "DELETE",
        &format!("/api/suggestions/{}", sug.id),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_res["ok"], true);
}

#[test]
fn suggestions_and_ask_mod_v2_cards_and_modals_serialize_without_nulls() {
    let sug_submit_json = serde_json::to_value(sug_modals::build_submit_modal(true, true)).unwrap();
    assert_no_null_fields(&sug_submit_json);

    let sug_reject_json =
        serde_json::to_value(sug_modals::build_reject_modal(42, "Test suggestion")).unwrap();
    assert_no_null_fields(&sug_reject_json);

    let ask_open_json = serde_json::to_value(ask_mod_modals::build_ask_mod_modal()).unwrap();
    assert_no_null_fields(&ask_open_json);

    let ask_close_json =
        serde_json::to_value(ask_mod_modals::build_close_modal(7, "Rule question")).unwrap();
    assert_no_null_fields(&ask_close_json);

    let sug_hub =
        serde_json::to_value(sug_cards::build_hub_panel_components(12, true, true)).unwrap();
    assert!(sug_hub.is_array());
    assert_eq!(sug_hub[0]["type"], 17);

    let ask_hub = serde_json::to_value(ask_mod_cards::build_hub_panel_components(Some(
        "We are here to help!",
    )))
    .unwrap();
    assert!(ask_hub.is_array());
    assert_eq!(ask_hub[0]["type"], 17);
}

#[tokio::test]
async fn suggestions_and_ask_mod_hardening_guards_wildcards_and_tiebreakers() {
    let pool = common::test_pool().await;

    // 1. Suggestions: `public_only: true` MUST block `pending`/`rejected` even if `status` asks for them
    let s_pending = suggestions::submit_suggestion(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        "events",
        "Host a cozy book club",
        "Monthly queer book club discussion thread with spoiler tags.",
        false,
    )
    .await
    .unwrap();

    for forbidden in ["pending", "rejected"] {
        let (rows, total) = suggestions::list_suggestions(
            &pool,
            GUILD_ID,
            &SuggestionFilter {
                status: Some(forbidden),
                public_only: true,
                limit: 10,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(total, 0);
        assert!(rows.is_empty());
    }

    // LIKE wildcard escaping on suggestions search
    let (_, wc_sug) = suggestions::list_suggestions(
        &pool,
        GUILD_ID,
        &SuggestionFilter {
            search: Some("%"),
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(wc_sug, 0);

    // Approve suggestion, then disable feature -> cast_vote MUST be rejected
    suggestions::moderate_suggestion(&pool, GUILD_ID, s_pending.id, MOD_ID, true, None)
        .await
        .unwrap();
    suggestions::upsert_settings(
        &pool,
        GUILD_ID,
        &SuggestionSettingsUpdate {
            enabled: false,
            board_channel_id: None,
            mod_alert_channel_id: None,
            require_approval: true,
            allow_anonymous: true,
            auto_create_discussion_thread: false,
            suggestions_per_day: 3,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        suggestions::cast_vote(&pool, GUILD_ID, s_pending.id, VOTER_A, 1).await,
        Err(SuggestionError::Forbidden(_))
    ));

    // 2. Ask-a-Mod: atomic status guards, reopen clears close_summary, wildcard escaping, same-second tiebreaker
    let inq = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_ID,
            author_id: AUTHOR_ID,
            author_name: "River",
            topic: "question",
            subject: "Role color request",
            initial_message: "Could we add a sage green cosmetic role color?",
            parent_channel_id: 888_100,
            thread_id: 999_8100,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();

    // Wildcard search does not match unrelated inquiries
    let (_, wc_inq) = ask_mod::list_inquiries(
        &pool,
        GUILD_ID,
        &AskModFilter {
            search: Some("%"),
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(wc_inq, 0);

    // Reopen on an already-open inquiry fails
    assert!(matches!(
        ask_mod::reopen_inquiry(&pool, GUILD_ID, inq.id).await,
        Err(AskModError::Conflict(_))
    ));

    // Same-second tie-breaker: staff replies, then member replies in the SAME second -> awaiting_staff = true!
    let ts = "2026-12-01T12:00:00Z";
    ask_mod::record_message(
        &pool,
        &ask_mod::NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_ID,
            discord_message_id: Some(100_001),
            author_id: MOD_ID,
            author_name: "Mod",
            is_staff: true,
            via_dashboard: false,
            content: "Looking into it!",
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    ask_mod::record_message(
        &pool,
        &ask_mod::NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_ID,
            discord_message_id: Some(100_002),
            author_id: AUTHOR_ID,
            author_name: "River",
            is_staff: false,
            via_dashboard: false,
            content: "Thanks, one more detail!",
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE ask_mod_threads SET last_message_at = $2, last_staff_reply_at = $2 WHERE id = $1",
    )
    .bind(inq.id)
    .bind(ts)
    .execute(&pool)
    .await
    .unwrap();
    let (awaiting, awaiting_total) = ask_mod::list_inquiries(
        &pool,
        GUILD_ID,
        &AskModFilter {
            status: Some("awaiting_staff"),
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(awaiting_total, 1);
    assert_eq!(awaiting[0].id, inq.id);

    // Close -> second close rejected -> claim rejected on closed -> reopen clears close_summary
    let closed = ask_mod::close_inquiry(&pool, GUILD_ID, inq.id, MOD_ID, true, Some("Old summary"))
        .await
        .unwrap();
    assert_eq!(closed.close_summary.as_deref(), Some("Old summary"));
    assert!(matches!(
        ask_mod::close_inquiry(&pool, GUILD_ID, inq.id, MOD_ID, true, None).await,
        Err(AskModError::Conflict(_))
    ));
    assert!(matches!(
        ask_mod::claim_inquiry(&pool, GUILD_ID, inq.id, Some(MOD_ID), None).await,
        Err(AskModError::Conflict(_))
    ));
    let reopened = ask_mod::reopen_inquiry(&pool, GUILD_ID, inq.id)
        .await
        .unwrap();
    assert_eq!(reopened.status, "open");
    assert_eq!(reopened.close_summary, None);
}

#[tokio::test]
async fn ask_mod_concurrent_messages_and_erased_contributor_edits() {
    let pool = common::test_pool().await;
    let inq = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_ID,
            author_id: AUTHOR_ID,
            author_name: "Member",
            topic: "question",
            subject: "Joining a channel",
            initial_message: "Where can I join?",
            parent_channel_id: 1003,
            thread_id: 1004,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    let first = NewAskModMessage {
        inquiry_id: inq.id,
        guild_id: GUILD_ID,
        discord_message_id: Some(1005),
        author_id: MOD_ID,
        author_name: "Moderator",
        is_staff: true,
        via_dashboard: false,
        content: "Use the roles channel.",
        attachments: vec![],
    };
    let second = NewAskModMessage {
        author_id: AUTHOR_ID,
        author_name: "Member",
        discord_message_id: Some(1006),
        content: "Thanks!",
        is_staff: false,
        ..first.clone()
    };
    let (one, two) = tokio::join!(
        ask_mod::record_message(&pool, &first),
        ask_mod::record_message(&pool, &second),
    );
    assert!(one.unwrap().is_some() && two.unwrap().is_some());
    assert_eq!(
        ask_mod::get_inquiry(&pool, GUILD_ID, inq.id)
            .await
            .unwrap()
            .unwrap()
            .message_count,
        3
    );
    wlm_discord_bot::db::privacy::execute_member_erasure(&pool, MOD_ID)
        .await
        .unwrap();
    assert!(
        !ask_mod::update_recorded_message(&pool, GUILD_ID, 1005, "Content after erasure")
            .await
            .unwrap()
    );
    assert!(
        ask_mod::record_message(&pool, &first)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        ask_mod::update_recorded_message(&pool, GUILD_ID, 1006, "Found it!")
            .await
            .unwrap()
    );
    let (rows, total) = ask_mod::list_messages(&pool, GUILD_ID, inq.id, 50, 0)
        .await
        .unwrap();
    assert_eq!(total, 3);
    let erased = rows
        .iter()
        .find(|row| row.discord_message_id == Some(1005))
        .unwrap();
    assert_eq!(erased.author_id, 0);
    assert_eq!(erased.content, "[redacted]");
    assert_eq!(erased.attachments_json, "[]");
}
