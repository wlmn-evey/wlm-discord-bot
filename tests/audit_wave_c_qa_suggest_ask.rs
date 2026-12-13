mod common;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{Request, StatusCode, header};
use axum::routing::{get, patch, post};
use http_body_util::BodyExt;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::{ChannelType, GuildChannel};
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{ChannelId, ForumTagId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{AbortOnDrop, create_signed_session_cookie, test_pool};
use wlm_discord_bot::api;
use wlm_discord_bot::bot::qa::cards::build_mod_alert_question;
use wlm_discord_bot::bot::qa::forum::{
    DISCORD_FORUM_MAX_APPLIED_TAGS, merge_qa_forum_applied_tags, reconcile_all_forum_replies_once,
};
use wlm_discord_bot::bot::qa::workers::run_qa_xp_sweep;
use wlm_discord_bot::bot::suggestions::modals::{
    MODAL_SUBMIT_ANON, MODAL_SUBMIT_NAMED, parse_submit_modal_anonymity,
};
use wlm_discord_bot::bot::suggestions::{
    discussion_thread_kind_for_board, refresh_suggestion_board_card_with_status,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::ask_mod::{self, NewAskModInquiry, NewAskModMessage};
use wlm_discord_bot::db::qa::{
    self, QaError, QaSettingsUpdate, QuestionFilter, VoteTarget, XpAwardKind, XpCandidate,
};
use wlm_discord_bot::db::suggestions::{self, SuggestionError, SuggestionSettingsUpdate};
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_ID: u64 = 1_382_491_029_384_759_100;
const BOT_UID: u64 = 1_410_000_000_000_000_001;
const AUTHOR_ID: u64 = 1_410_000_000_000_000_010;
const ANSWERER_A: u64 = 1_410_000_000_000_000_011;
const ANSWERER_B: u64 = 1_410_000_000_000_000_012;
const VOTER_ID: u64 = 1_410_000_000_000_000_013;
const MOD_ID: u64 = 1_410_000_000_000_000_020;
const ADMIN_ID: u64 = 1_410_000_000_000_000_030;

const ROLE_BOT: u64 = 1_510_000_000_000_000_050;
const ROLE_ADMIN: u64 = 1_510_000_000_000_000_040;
const ROLE_MOD: u64 = 1_510_000_000_000_000_030;

const CH_TEXT_HOST: u64 = 1_610_000_000_000_000_001;
const CH_NEWS_HOST: u64 = 1_610_000_000_000_000_002;
const CH_FORUM_THREAD: u64 = 1_610_000_000_000_000_010;
const CH_SUG_THREAD: u64 = 1_610_000_000_000_000_011;
const CH_ASK_MOD_THREAD: u64 = 1_610_000_000_000_000_012;
const CH_MISSING_THREAD: u64 = 1_610_000_000_000_000_099;

#[derive(Default)]
struct MockDiscordState {
    channel_patches: Mutex<Vec<(u64, String)>>,
    message_edits: Mutex<Vec<(u64, u64, String)>>,
    message_posts: Mutex<Vec<(u64, String)>>,
    message_deletes: Mutex<Vec<(u64, u64)>>,
    fail_delete_502: AtomicBool,
}

fn mock_message_json(channel_id: u64, message_id: u64) -> String {
    json!({
        "id": message_id.to_string(),
        "channel_id": channel_id.to_string(),
        "author": {
            "id": BOT_UID.to_string(),
            "username": "wlm-bot",
            "discriminator": "0",
            "bot": true
        },
        "content": "",
        "timestamp": "2026-12-07T12:00:00Z",
        "tts": false,
        "mention_everyone": false,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": [],
        "pinned": false,
        "type": 0
    })
    .to_string()
}

async fn spawn_mock_discord_server() -> (String, Arc<MockDiscordState>, AbortOnDrop) {
    let rec = Arc::new(MockDiscordState::default());

    async fn get_channel(AxumPath(channel_id): AxumPath<u64>) -> (StatusCode, String) {
        if channel_id == CH_MISSING_THREAD {
            return (
                StatusCode::NOT_FOUND,
                json!({ "code": 10003, "message": "Unknown Channel" }).to_string(),
            );
        }
        (
            StatusCode::OK,
            json!({
                "id": channel_id.to_string(),
                "type": 0,
                "guild_id": GUILD_ID.to_string(),
                "name": "mock-channel",
                "position": 1
            })
            .to_string(),
        )
    }

    async fn patch_channel(
        AxumState(rec): AxumState<Arc<MockDiscordState>>,
        AxumPath(channel_id): AxumPath<u64>,
        body: String,
    ) -> (StatusCode, String) {
        rec.channel_patches.lock().unwrap().push((channel_id, body));
        (
            StatusCode::BAD_GATEWAY,
            json!({ "message": "mock patch recorded" }).to_string(),
        )
    }

    async fn get_messages(AxumPath(channel_id): AxumPath<u64>) -> (StatusCode, String) {
        if channel_id == CH_MISSING_THREAD {
            return (
                StatusCode::NOT_FOUND,
                json!({ "code": 10003, "message": "Unknown Channel" }).to_string(),
            );
        }
        (StatusCode::OK, "[]".to_string())
    }

    async fn post_message(
        AxumState(rec): AxumState<Arc<MockDiscordState>>,
        AxumPath(channel_id): AxumPath<u64>,
        body: String,
    ) -> (StatusCode, String) {
        rec.message_posts.lock().unwrap().push((channel_id, body));
        (StatusCode::OK, mock_message_json(channel_id, 9_900_001))
    }

    async fn edit_message(
        AxumState(rec): AxumState<Arc<MockDiscordState>>,
        AxumPath((channel_id, message_id)): AxumPath<(u64, u64)>,
        body: String,
    ) -> (StatusCode, String) {
        rec.message_edits
            .lock()
            .unwrap()
            .push((channel_id, message_id, body));
        (StatusCode::OK, mock_message_json(channel_id, message_id))
    }

    async fn delete_message(
        AxumState(rec): AxumState<Arc<MockDiscordState>>,
        AxumPath((channel_id, message_id)): AxumPath<(u64, u64)>,
    ) -> (StatusCode, String) {
        rec.message_deletes
            .lock()
            .unwrap()
            .push((channel_id, message_id));
        if rec.fail_delete_502.load(Ordering::SeqCst) {
            return (
                StatusCode::BAD_GATEWAY,
                json!({ "message": "Upstream Discord error" }).to_string(),
            );
        }
        (StatusCode::NO_CONTENT, String::new())
    }

    async fn create_dm() -> (StatusCode, String) {
        (
            StatusCode::OK,
            json!({
                "id": "1610000000000000900",
                "type": 1,
                "recipients": []
            })
            .to_string(),
        )
    }

    let mock_app = Router::new()
        .route("/api/v10/users/@me/channels", post(create_dm))
        .route(
            "/api/v10/channels/{channel_id}",
            get(get_channel).patch(patch_channel),
        )
        .route(
            "/api/v10/channels/{channel_id}/messages",
            get(get_messages).post(post_message),
        )
        .route(
            "/api/v10/channels/{channel_id}/messages/{message_id}",
            patch(edit_message).delete(delete_message),
        )
        .with_state(rec.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });
    (format!("http://{addr}"), rec, AbortOnDrop(handle))
}

fn make_role(id: u64, name: &str, position: i16, permissions: Permissions) -> Role {
    let mut role = Role::default();
    role.id = RoleId::new(id);
    role.guild_id = GuildId::new(GUILD_ID);
    role.name = name.parse().unwrap();
    role.position = position;
    role.permissions = permissions;
    role
}

fn make_member(user_id: u64, username: &str, roles: &[u64]) -> Member {
    let mut user = User::default();
    user.id = UserId::new(user_id);
    user.name = username.parse().unwrap();
    let mut member = Member::default();
    member.guild_id = GuildId::new(GUILD_ID);
    member.user = user;
    let role_ids: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
    member.roles = serde_json::from_value(json!(role_ids)).unwrap();
    member
}

fn make_channel(id: u64, name: &str, kind: ChannelType) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(id);
    ch.base.guild_id = GuildId::new(GUILD_ID);
    ch.base.kind = kind;
    ch.base.name = name.parse().unwrap();
    ch
}

async fn attach_mock_discord(state: &AppState) -> (Arc<MockDiscordState>, AbortOnDrop) {
    let (proxy_url, rec, server_guard) = spawn_mock_discord_server().await;
    let token: serenity::Token = "Bot.test-token.placeholder".parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let http = Arc::new(
        HttpBuilder::new(token)
            .client(client)
            .proxy(proxy_url)
            .ratelimiter_disabled(true)
            .build(),
    );
    let cache = Arc::new(Cache::default());

    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-test-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    let mut guild = Guild::default();
    guild.id = GuildId::new(GUILD_ID);
    guild.name = "Wave C QA Test Guild".parse().unwrap();
    guild.owner_id = UserId::new(ADMIN_ID);

    for r in [
        make_role(
            GUILD_ID,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        ),
        make_role(ROLE_MOD, "Moderator", 10, Permissions::MODERATE_MEMBERS),
        make_role(ROLE_ADMIN, "Admin", 20, Permissions::ADMINISTRATOR),
        make_role(ROLE_BOT, "WLM Bot", 30, Permissions::ADMINISTRATOR),
    ] {
        guild.roles.insert(r);
    }

    for m in [
        make_member(BOT_UID, "wlm-test-bot", &[ROLE_BOT]),
        make_member(ADMIN_ID, "admin", &[ROLE_ADMIN]),
        make_member(MOD_ID, "moderator", &[ROLE_MOD]),
        make_member(AUTHOR_ID, "author", &[]),
    ] {
        guild.members.insert(m);
    }

    let channels = vec![
        make_channel(CH_TEXT_HOST, "ask-a-mod", ChannelType::Text),
        make_channel(CH_NEWS_HOST, "announcements", ChannelType::News),
        make_channel(CH_FORUM_THREAD, "qa-forum-thread", ChannelType::Text),
        make_channel(CH_SUG_THREAD, "sug-forum-thread", ChannelType::Text),
        make_channel(CH_ASK_MOD_THREAD, "ask-mod-private", ChannelType::Text),
    ];

    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(&channels).unwrap();
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    state
        .mark_bot_ready(
            "wlm-test-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;

    (rec, server_guard)
}

fn make_state(pool: sqlx::PgPool) -> AppState {
    let mut map = HashMap::new();
    map.insert("GUILD_ID".to_string(), GUILD_ID.to_string());
    map.insert(
        "DASHBOARD_ORIGIN".to_string(),
        "http://localhost:5173".to_string(),
    );
    map.insert(
        "DISCORD_BOT_TOKEN".to_string(),
        "Bot.test-token.placeholder".to_string(),
    );
    map.insert("FLAG_MODERATOR_ROLE_IDS".to_string(), ROLE_MOD.to_string());
    let cfg = AppConfig::from_map(&map);
    AppState::new(pool, cfg, vec![], CancellationToken::new())
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header(header::ORIGIN, "http://localhost:5173")
        .header("x-requested-with", "fetch");
    let body_bytes = if let Some(payload) = body {
        req = req.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&payload).unwrap())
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
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

fn default_qa_settings() -> QaSettingsUpdate {
    QaSettingsUpdate {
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
        xp_accepted_answer: 30,
        xp_highly_voted_question: 10,
        xp_highly_voted_answer: 15,
        highly_voted_question_threshold: 5,
        highly_voted_answer_threshold: 5,
        questions_per_day: 20,
        answers_per_day: 20,
    }
}

#[tokio::test]
async fn qa_01_revision_guard_prevents_pending_bait_and_switch() {
    let pool = test_pool().await;
    let state = make_state(pool.clone());
    let app = api::build_router(state.clone());
    let mod_cookie =
        create_signed_session_cookie(&state, "wc-qa01-mod", MOD_ID, false, true, false).await;

    let cat = qa::create_category(&pool, GUILD_ID, "General", None, 1, None, ADMIN_ID)
        .await
        .unwrap();
    let original = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Benign initial question title?",
        "This is a harmless initial question submitted for moderator review.",
        &[],
        false,
    )
    .await
    .unwrap();
    let orig_rev =
        qa::question_revision_token(&original.title, &original.body, &original.updated_at);

    // Mod alert card must embed the exact revision token in its Approve button custom_id.
    let card_json =
        serde_json::to_value(build_mod_alert_question(&original, &[], "Author", false)).unwrap();
    let expected_approve_cid = format!("qa:mod:q:{}:approve:{orig_rev}", original.id);
    assert!(
        card_json.to_string().contains(&expected_approve_cid),
        "mod-alert card must embed revision token in approve button custom_id"
    );

    // Author performs a same-second bait-and-switch edit while still pending.
    let (edited, returned_to_pending) = qa::edit_question(
        &pool,
        GUILD_ID,
        original.id,
        AUTHOR_ID,
        "Bait-and-switch malicious title",
        "Completely replaced body content after moderator already loaded the card.",
        None,
    )
    .await
    .unwrap();
    assert!(!returned_to_pending);
    let edited_rev = qa::question_revision_token(&edited.title, &edited.body, &edited.updated_at);
    assert_ne!(
        orig_rev, edited_rev,
        "revision token must change even on same-second edits"
    );

    // Approving with the stale revision returns 409 Conflict and leaves question pending.
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/moderate", original.id),
        &mod_cookie,
        Some(json!({
            "status": "approved",
            "expected_revision": orig_rev
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let still_pending = qa::get_question(&pool, GUILD_ID, original.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(still_pending.status, "pending");

    // Stale expected_updated_at also returns 409 Conflict.
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/moderate", original.id),
        &mod_cookie,
        Some(json!({
            "status": "approved",
            "expected_updated_at": "1999-01-01T00:00:00Z"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Approving with the fresh revision succeeds.
    let (st, body) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/moderate", original.id),
        &mod_cookie,
        Some(json!({
            "status": "approved",
            "expected_revision": edited_rev
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "approved");
    assert!(body["revision"].as_str().is_some_and(|r| !r.is_empty()));
}

#[tokio::test]
async fn opted_out_users_do_not_fill_the_q_and_a_award_batch() {
    let pool = test_pool().await;
    let cfg = qa::upsert_settings(&pool, GUILD_ID, &default_qa_settings())
        .await
        .unwrap();
    let category = qa::create_category(&pool, GUILD_ID, "Support", None, 1, None, ADMIN_ID)
        .await
        .unwrap();
    sqlx::query("INSERT INTO qa_questions (guild_id, category_id, author_id, title, body, status, vote_score)
        SELECT $1, $2, author, 'Question', 'Body', 'approved', 1000 FROM generate_series(1,101) author")
        .bind(GUILD_ID as i64).bind(category.id).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO processing_restrictions (scope_key, user_id, restriction_type)
        SELECT $1, author, 'xp_tracking' FROM generate_series(1,100) author",
    )
    .bind(format!("guild:{GUILD_ID}"))
    .execute(&pool)
    .await
    .unwrap();
    let candidates = qa::list_xp_candidates(&pool, GUILD_ID, &cfg).await.unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].user_id, 101);
}

#[tokio::test]
async fn qa_02_blocks_self_accepted_xp_and_deduplicates_per_question() {
    let pool = test_pool().await;
    let state = make_state(pool.clone());
    let cfg = qa::upsert_settings(&pool, GUILD_ID, &default_qa_settings())
        .await
        .unwrap();

    assert!(!qa::is_accepted_answer_xp_eligible(
        AUTHOR_ID as i64,
        AUTHOR_ID as i64
    ));
    assert!(qa::is_accepted_answer_xp_eligible(
        AUTHOR_ID as i64,
        ANSWERER_A as i64
    ));

    let cat = qa::create_category(&pool, GUILD_ID, "Support", None, 1, None, ADMIN_ID)
        .await
        .unwrap();
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "How do direct forum replies handle accepted XP?",
        "Checking self-accept XP farming prevention.",
        &[],
        true,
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
        CH_TEXT_HOST,
        CH_FORUM_THREAD,
        CH_FORUM_THREAD,
    )
    .await
    .unwrap();

    // Author posts a direct Forum reply on their own question and self-accepts it.
    let self_reply = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q.id,
        AUTHOR_ID,
        9_100_001,
        "Answering my own question to test XP farming block.",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    qa::accept_answer(&pool, GUILD_ID, q.id, self_reply.id, AUTHOR_ID)
        .await
        .unwrap();

    // Candidate scan and XP sweep must award ZERO XP for self-acceptance.
    let candidates = qa::list_xp_candidates(&pool, GUILD_ID, &cfg).await.unwrap();
    assert!(
        candidates.is_empty(),
        "self-accepted direct Forum reply must never produce XP candidates"
    );
    assert_eq!(run_qa_xp_sweep(&state).await, 0);

    // Direct call to record_xp_award_and_grant also refuses self-accepted XP in-transaction.
    let direct_attempt = qa::record_xp_award_and_grant(
        &pool,
        GUILD_ID,
        &XpCandidate {
            kind: XpAwardKind::AcceptedAnswer,
            target_id: q.id,
            user_id: AUTHOR_ID,
            xp_amount: 30,
        },
    )
    .await
    .unwrap();
    assert!(direct_attempt.is_none());
    assert!(
        db::levels::get_user(&pool, AUTHOR_ID, GUILD_ID)
            .await
            .unwrap()
            .is_none()
    );

    // Now two other members post approved answers; rotating acceptance awards XP AT MOST ONCE per question.
    let ans_a = qa::submit_answer(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_A,
        "Helpful answer from member A.",
        true,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, ans_a.id, MOD_ID, "approved", None)
        .await
        .unwrap();

    let ans_b = qa::submit_answer(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_B,
        "Helpful answer from member B.",
        true,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, ans_b.id, MOD_ID, "approved", None)
        .await
        .unwrap();

    qa::accept_answer(&pool, GUILD_ID, q.id, ans_a.id, AUTHOR_ID)
        .await
        .unwrap();
    assert_eq!(run_qa_xp_sweep(&state).await, 1);
    assert_eq!(
        db::levels::get_user(&pool, ANSWERER_A, GUILD_ID)
            .await
            .unwrap()
            .unwrap()
            .xp,
        30
    );

    // Switching acceptance to ANSWERER_B must NOT mint a second accepted_answer XP award!
    qa::accept_answer(&pool, GUILD_ID, q.id, ans_b.id, AUTHOR_ID)
        .await
        .unwrap();
    assert_eq!(run_qa_xp_sweep(&state).await, 0);
    assert!(
        db::levels::get_user(&pool, ANSWERER_B, GUILD_ID)
            .await
            .unwrap()
            .is_none(),
        "rotating acceptance across answers on the same question must cap XP at 1 award per question"
    );
}

#[tokio::test]
async fn qa_03_dashboard_reject_syncs_forum_and_qa_04_keeps_db_row_on_discord_failure() {
    let pool = test_pool().await;
    let state = make_state(pool.clone());
    let (mock, _server) = attach_mock_discord(&state).await;
    let app = api::build_router(state.clone());
    let mod_cookie =
        create_signed_session_cookie(&state, "wc-qa03-mod", MOD_ID, false, true, false).await;

    let cat = qa::create_category(&pool, GUILD_ID, "Community", None, 1, None, ADMIN_ID)
        .await
        .unwrap();
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Question synced to Forum",
        "Initial body published to Discord Forum.",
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
        CH_TEXT_HOST,
        CH_FORUM_THREAD,
        CH_FORUM_THREAD,
    )
    .await
    .unwrap();

    // Seed an approved answer with a linked Discord message BEFORE testing QA-04.
    let ans = qa::submit_answer(
        &pool,
        GUILD_ID,
        q.id,
        ANSWERER_A,
        "Abusive response needing deletion.",
        false,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, ans.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_answer_forum_message(&pool, GUILD_ID, ans.id, 9_800_001)
        .await
        .unwrap();

    // QA-04: When Discord DELETE fails (502), delete_qa_answer MUST return 502 and keep DB row!
    mock.fail_delete_502.store(true, Ordering::SeqCst);
    let (st, _) = send_json(
        &app,
        "DELETE",
        &format!("/api/qa/answers/{}", ans.id),
        &mod_cookie,
        Some(json!({ "delete_discord_message": true, "reason": "Rule violation" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert!(
        qa::get_answer(&pool, GUILD_ID, ans.id)
            .await
            .unwrap()
            .is_some(),
        "DB answer row must remain intact when Discord deletion fails so moderators can retry"
    );

    // Once Discord deletion succeeds, delete_qa_answer removes both Discord message and DB row.
    mock.fail_delete_502.store(false, Ordering::SeqCst);
    let (st, body) = send_json(
        &app,
        "DELETE",
        &format!("/api/qa/answers/{}", ans.id),
        &mod_cookie,
        Some(json!({ "delete_discord_message": true, "reason": "Rule violation" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["discord_message_deleted"], true);
    assert!(
        mock.message_deletes
            .lock()
            .unwrap()
            .contains(&(CH_FORUM_THREAD, 9_800_001)),
        "delete_qa_answer must call Discord DELETE on the linked Forum message"
    );
    assert!(
        qa::get_answer(&pool, GUILD_ID, ans.id)
            .await
            .unwrap()
            .is_none()
    );

    // QA-03: Rejecting a Forum-linked question via Dashboard MUST sync/redact & lock/archive the thread!
    mock.message_edits.lock().unwrap().clear();
    mock.channel_patches.lock().unwrap().clear();
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/qa/questions/{}/moderate", q.id),
        &mod_cookie,
        Some(json!({ "status": "rejected", "reason": "Violates guidelines" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let edits = mock.message_edits.lock().unwrap().clone();
    assert!(
        edits
            .iter()
            .any(|(ch, mid, _)| *ch == CH_FORUM_THREAD && *mid == CH_FORUM_THREAD),
        "Dashboard reject must edit/redact the linked Forum starter message"
    );
    let patches = mock.channel_patches.lock().unwrap().clone();
    assert!(
        patches.iter().any(|(ch, body)| {
            *ch == CH_FORUM_THREAD
                && serde_json::from_str::<Value>(body).is_ok_and(|v| {
                    v.get("locked").and_then(Value::as_bool) == Some(true)
                        && v.get("archived").and_then(Value::as_bool) == Some(true)
                })
        }),
        "Dashboard reject must lock and archive the linked Forum thread; got patches: {patches:?}"
    );
}

#[tokio::test]
async fn qa_05_ask_mod_rejects_news_host_and_suggestions_use_news_thread() {
    let pool = test_pool().await;
    let state = make_state(pool.clone());
    let (_mock, _server) = attach_mock_discord(&state).await;
    let app = api::build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "wc-qa05-admin", ADMIN_ID, true, true, true).await;

    // Announcement (`News`) channel MUST be rejected as Ask-a-Mod private thread host.
    let (st, body) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_NEWS_HOST.to_string(),
            "staff_alert_channel_id": null,
            "ping_role_ids": [],
            "max_open_per_user": 2,
            "cooldown_minutes": 5,
            "auto_archive_minutes": 4320,
            "welcome_message": null,
            "dm_on_close": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("announcement")
    );

    // Standard Text channel succeeds.
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/ask-mod/settings",
        &admin_cookie,
        Some(json!({
            "enabled": true,
            "parent_channel_id": CH_TEXT_HOST.to_string(),
            "staff_alert_channel_id": null,
            "ping_role_ids": [],
            "max_open_per_user": 2,
            "cooldown_minutes": 5,
            "auto_archive_minutes": 4320,
            "welcome_message": null,
            "dm_on_close": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Suggestion discussion thread kind selects NewsThread for Announcement boards.
    assert_eq!(
        discussion_thread_kind_for_board(Some(ChannelType::News)),
        ChannelType::NewsThread
    );
    assert_eq!(
        discussion_thread_kind_for_board(Some(ChannelType::Text)),
        ChannelType::PublicThread
    );
    assert_eq!(
        discussion_thread_kind_for_board(None),
        ChannelType::PublicThread
    );
}

#[tokio::test]
async fn qa_06_suggestion_anonymity_conflict_and_qa_07_card_content_never_unlocks() {
    let pool = test_pool().await;
    let state = make_state(pool.clone());
    let (mock, _server) = attach_mock_discord(&state).await;

    // QA-06: Verify modal anonymity parser.
    assert_eq!(
        parse_submit_modal_anonymity(MODAL_SUBMIT_ANON, Some(false)),
        (true, false)
    );
    assert_eq!(
        parse_submit_modal_anonymity(MODAL_SUBMIT_ANON, Some(true)),
        (true, true)
    );
    assert_eq!(
        parse_submit_modal_anonymity(MODAL_SUBMIT_NAMED, None),
        (false, true)
    );

    // Disable anonymity while modal was open -> submit_suggestion_checked MUST abort with Conflict
    // instead of silently attributing the member's name!
    suggestions::upsert_settings(
        &pool,
        GUILD_ID,
        &SuggestionSettingsUpdate {
            enabled: true,
            require_approval: false,
            board_channel_id: Some(CH_TEXT_HOST),
            mod_alert_channel_id: None,
            auto_create_discussion_thread: false,
            allow_anonymous: false,
            suggestions_per_day: 10,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        suggestions::submit_suggestion_checked(
            &pool,
            GUILD_ID,
            AUTHOR_ID,
            "general",
            "Anonymous suggestion submitted mid-toggle",
            "The submitter expected anonymity and must not be silently de-anonymized.",
            false,
            true,
        )
        .await,
        Err(SuggestionError::Conflict(_))
    ));

    // Named submission succeeds when anonymity is disabled.
    let sug = suggestions::submit_suggestion_checked(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        "general",
        "Named suggestion with board card",
        "Testing card-content-only vote refresh without unlocking locked threads.",
        true,
        false,
    )
    .await
    .unwrap();
    suggestions::set_board_post(
        &pool,
        GUILD_ID,
        sug.id,
        CH_SUG_THREAD,
        CH_SUG_THREAD,
        Some(CH_SUG_THREAD),
    )
    .await
    .unwrap();

    // QA-07: CardContentOnly refresh edits the message directly and sends ZERO thread PATCH calls.
    mock.channel_patches.lock().unwrap().clear();
    mock.message_edits.lock().unwrap().clear();
    let handle = state.discord_handle().await.unwrap();
    let (_, ok) = refresh_suggestion_board_card_with_status(
        &handle.http,
        Some(&handle.cache),
        &state,
        GUILD_ID,
        sug.id,
    )
    .await;
    assert!(ok);
    assert_eq!(mock.message_edits.lock().unwrap().len(), 1);
    assert!(
        mock.channel_patches.lock().unwrap().is_empty(),
        "Suggestion card-content refresh must never PATCH thread locked/archived metadata"
    );
}

#[tokio::test]
async fn qa_08_advisory_locks_serialize_daily_quotas() {
    let pool = test_pool().await;
    let mut cfg = default_qa_settings();
    cfg.questions_per_day = 2;
    cfg.answers_per_day = 2;
    qa::upsert_settings(&pool, GUILD_ID, &cfg).await.unwrap();
    suggestions::upsert_settings(
        &pool,
        GUILD_ID,
        &SuggestionSettingsUpdate {
            enabled: true,
            require_approval: true,
            board_channel_id: None,
            mod_alert_channel_id: None,
            auto_create_discussion_thread: false,
            allow_anonymous: true,
            suggestions_per_day: 2,
        },
    )
    .await
    .unwrap();

    let cat = qa::create_category(&pool, GUILD_ID, "Quota Test", None, 1, None, ADMIN_ID)
        .await
        .unwrap();

    // 1. Concurrent ask_question burst: strictly 2 succeed, 6 rate-limited.
    let mut q_tasks = JoinSet::new();
    for i in 0..8 {
        let p = pool.clone();
        let cat_id = cat.id;
        q_tasks.spawn(async move {
            qa::ask_question(
                &p,
                GUILD_ID,
                AUTHOR_ID,
                cat_id,
                &format!("Concurrent quota question #{i}?"),
                "Checking transactional advisory lock quota serialization under burst load.",
                &[],
                false,
            )
            .await
        });
    }
    let mut q_ok = 0usize;
    let mut q_limited = 0usize;
    let mut approved_qid = None;
    while let Some(res) = q_tasks.join_next().await {
        match res.unwrap() {
            Ok(row) => {
                q_ok += 1;
                if approved_qid.is_none() {
                    approved_qid = Some(row.id);
                }
            }
            Err(QaError::RateLimited(_)) => q_limited += 1,
            Err(other) => panic!("unexpected ask_question error: {other}"),
        }
    }
    assert_eq!(q_ok, 2);
    assert_eq!(q_limited, 6);

    let qid = approved_qid.unwrap();
    qa::moderate_question(&pool, GUILD_ID, qid, MOD_ID, "approved", None)
        .await
        .unwrap();

    // Create 7 more approved questions (by distinct authors) so ANSWERER_A can fire 8 concurrent
    // answers across 8 distinct questions without hitting the 1-answer-per-question uniqueness rule.
    let mut answer_target_qids = vec![qid];
    for i in 1..8u64 {
        let extra_q = qa::ask_question(
            &pool,
            GUILD_ID,
            AUTHOR_ID + 100 + i,
            cat.id,
            &format!("Target question #{i} for answer quota test"),
            "Testing concurrent answer daily quota advisory lock serialization.",
            &[],
            false,
        )
        .await
        .unwrap();
        qa::moderate_question(&pool, GUILD_ID, extra_q.id, MOD_ID, "approved", None)
            .await
            .unwrap();
        answer_target_qids.push(extra_q.id);
    }

    // 2. Concurrent submit_answer burst: strictly 2 succeed, 6 rate-limited.
    let mut a_tasks = JoinSet::new();
    for (i, target_qid) in answer_target_qids.into_iter().enumerate() {
        let p = pool.clone();
        a_tasks.spawn(async move {
            qa::submit_answer(
                &p,
                GUILD_ID,
                target_qid,
                ANSWERER_A,
                &format!("Concurrent answer quota attempt #{i}."),
                false,
            )
            .await
        });
    }
    let mut a_ok = 0usize;
    let mut a_limited = 0usize;
    while let Some(res) = a_tasks.join_next().await {
        match res.unwrap() {
            Ok(_) => a_ok += 1,
            Err(QaError::RateLimited(_)) => a_limited += 1,
            Err(other) => panic!("unexpected submit_answer error: {other}"),
        }
    }
    assert_eq!(a_ok, 2);
    assert_eq!(a_limited, 6);

    // 3. Concurrent submit_suggestion burst: strictly 2 succeed, 6 rate-limited.
    let mut s_tasks = JoinSet::new();
    for i in 0..8 {
        let p = pool.clone();
        s_tasks.spawn(async move {
            suggestions::submit_suggestion_checked(
                &p,
                GUILD_ID,
                AUTHOR_ID,
                "general",
                &format!("Concurrent suggestion #{i}"),
                "Testing transactional advisory lock on daily suggestion quotas.",
                false,
                true,
            )
            .await
        });
    }
    let mut s_ok = 0usize;
    let mut s_limited = 0usize;
    while let Some(res) = s_tasks.join_next().await {
        match res.unwrap() {
            Ok(_) => s_ok += 1,
            Err(SuggestionError::RateLimited(_)) => s_limited += 1,
            Err(other) => panic!("unexpected submit_suggestion error: {other}"),
        }
    }
    assert_eq!(s_ok, 2);
    assert_eq!(s_limited, 6);
}

#[tokio::test]
async fn qa_09_clears_missing_thread_and_advances_watermark_and_perf_10_caps_closed_window() {
    let pool = test_pool().await;
    let state = make_state(pool.clone());
    let (_mock, _server) = attach_mock_discord(&state).await;
    qa::upsert_settings(&pool, GUILD_ID, &default_qa_settings())
        .await
        .unwrap();

    let cat = qa::create_category(&pool, GUILD_ID, "Reconcile", None, 1, None, ADMIN_ID)
        .await
        .unwrap();

    // 1. Orphaned Forum thread (Discord returns 404/10003) -> cleared and watermark advances!
    let q_orphan = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Question whose Forum thread was manually deleted",
        "Verifying QA-09 clears stale forum_thread_id and advances reconcile watermark.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q_orphan.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_question_forum_post(
        &pool,
        GUILD_ID,
        q_orphan.id,
        CH_TEXT_HOST,
        CH_MISSING_THREAD,
        CH_MISSING_THREAD,
    )
    .await
    .unwrap();

    let handle = state.discord_handle().await.unwrap();
    let summary = reconcile_all_forum_replies_once(
        &handle.http,
        &handle.cache,
        &state,
        GUILD_ID,
        "ready",
        false,
    )
    .await;
    assert_eq!(summary.threads_checked, 1);
    assert!(
        !summary.had_failures,
        "confirmed 404 thread must be healed rather than blocking reconcile watermark"
    );
    let healed = qa::get_question(&pool, GUILD_ID, q_orphan.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(healed.forum_thread_id, None);

    // 2. PERF-10: Closed-thread reconcile window excludes old closed threads while keeping recent + approved.
    let q_open = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Active approved Forum question",
        "Always included in reconciliation.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q_open.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_question_forum_post(
        &pool,
        GUILD_ID,
        q_open.id,
        CH_TEXT_HOST,
        9_200_001,
        9_200_001,
    )
    .await
    .unwrap();

    let q_recent_closed = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Recently closed Forum question",
        "Included within 30-day closed window.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(
        &pool,
        GUILD_ID,
        q_recent_closed.id,
        MOD_ID,
        "approved",
        None,
    )
    .await
    .unwrap();
    qa::set_question_forum_post(
        &pool,
        GUILD_ID,
        q_recent_closed.id,
        CH_TEXT_HOST,
        9_200_002,
        9_200_002,
    )
    .await
    .unwrap();
    qa::close_question(
        &pool,
        GUILD_ID,
        q_recent_closed.id,
        MOD_ID,
        "Answered",
        None,
    )
    .await
    .unwrap();

    let q_old_closed = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Ancient closed Forum question",
        "Should be excluded by automated closed-thread cutoff.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q_old_closed.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    qa::set_question_forum_post(
        &pool,
        GUILD_ID,
        q_old_closed.id,
        CH_TEXT_HOST,
        9_200_003,
        9_200_003,
    )
    .await
    .unwrap();
    qa::close_question(&pool, GUILD_ID, q_old_closed.id, MOD_ID, "Old", None)
        .await
        .unwrap();
    sqlx::query("UPDATE qa_questions SET closed_at = '2020-01-01T00:00:00Z' WHERE id = $1")
        .bind(q_old_closed.id)
        .execute(&pool)
        .await
        .unwrap();

    let windowed = qa::list_forum_linked_questions_windowed(
        &pool,
        GUILD_ID,
        false,
        Some("2025-01-01T00:00:00Z"),
        50,
        0,
    )
    .await
    .unwrap();
    let windowed_ids: Vec<i64> = windowed.iter().map(|q| q.id).collect();
    assert_eq!(windowed_ids, vec![q_recent_closed.id, q_open.id]);

    let manual_all = qa::list_forum_linked_questions_windowed(&pool, GUILD_ID, false, None, 50, 0)
        .await
        .unwrap();
    assert_eq!(manual_all.len(), 3);
}

#[tokio::test]
async fn qa_12_qa_13_qa_15_disabled_category_and_answer_vote_guards() {
    let pool = test_pool().await;
    qa::upsert_settings(&pool, GUILD_ID, &default_qa_settings())
        .await
        .unwrap();

    let cat_en = qa::create_category(&pool, GUILD_ID, "Active Cat", None, 1, None, ADMIN_ID)
        .await
        .unwrap();
    let cat_dis = qa::create_category(&pool, GUILD_ID, "Hidden Cat", None, 2, None, ADMIN_ID)
        .await
        .unwrap();
    let tag_en = qa::create_tag(&pool, GUILD_ID, "visible-tag")
        .await
        .unwrap();
    let tag_dis = qa::create_tag(&pool, GUILD_ID, "hidden-tag").await.unwrap();

    let q_en = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat_en.id,
        "Visible unicorn question",
        "Lives in an enabled category.",
        &[tag_en.id],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q_en.id, MOD_ID, "approved", None)
        .await
        .unwrap();

    let q_dis = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat_dis.id,
        "Hidden unicorn question",
        "Lives in a category that will be disabled.",
        &[tag_dis.id],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q_dis.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    let ans_dis = qa::submit_answer(
        &pool,
        GUILD_ID,
        q_dis.id,
        ANSWERER_A,
        "Approved answer before category was disabled.",
        false,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, ans_dis.id, MOD_ID, "approved", None)
        .await
        .unwrap();

    // Disable cat_dis.
    qa::update_category(
        &pool,
        GUILD_ID,
        cat_dis.id,
        None,
        None,
        None,
        Some(false),
        None,
    )
    .await
    .unwrap();

    // QA-15: Public counts, tags, browse filter, and search MUST exclude disabled categories.
    assert_eq!(
        qa::count_approved_questions(&pool, GUILD_ID).await.unwrap(),
        1
    );
    let pub_tags = qa::list_public_tags(&pool, GUILD_ID).await.unwrap();
    let en_tag = pub_tags.iter().find(|t| t.id == tag_en.id).unwrap();
    let dis_tag = pub_tags.iter().find(|t| t.id == tag_dis.id).unwrap();
    assert_eq!(en_tag.question_count, 1);
    assert_eq!(dis_tag.question_count, 0);

    let (browse_rows, browse_total) = qa::list_questions(
        &pool,
        GUILD_ID,
        &QuestionFilter {
            status: Some("approved"),
            enabled_categories_only: true,
            limit: 20,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(browse_total, 1);
    assert_eq!(browse_rows[0].id, q_en.id);

    let (search_rows, search_total) =
        qa::search_public_questions(&pool, GUILD_ID, "unicorn", None, None, 20, 0)
            .await
            .unwrap();
    assert_eq!(search_total, 1);
    assert_eq!(search_rows[0].id, q_en.id);

    // QA-12: Disabled-category question blocks new answers, accepting, and voting.
    assert!(matches!(
        qa::submit_answer(
            &pool,
            GUILD_ID,
            q_dis.id,
            ANSWERER_B,
            "Should not be allowed in disabled category.",
            false
        )
        .await,
        Err(QaError::Conflict(_))
    ));
    assert!(matches!(
        qa::accept_answer(&pool, GUILD_ID, q_dis.id, ans_dis.id, AUTHOR_ID).await,
        Err(QaError::Conflict(_))
    ));
    assert!(matches!(
        qa::cast_vote(
            &pool,
            GUILD_ID,
            VOTER_ID,
            VoteTarget::Question,
            q_dis.id,
            1,
            || true
        )
        .await,
        Err(QaError::Conflict(_))
    ));
    assert!(matches!(
        qa::cast_vote(
            &pool,
            GUILD_ID,
            VOTER_ID,
            VoteTarget::Answer,
            ans_dis.id,
            1,
            || true
        )
        .await,
        Err(QaError::Conflict(_))
    ));

    // QA-12: Voting on an answer under a closed/rejected/pending parent question is blocked.
    let ans_en = qa::submit_answer(
        &pool,
        GUILD_ID,
        q_en.id,
        ANSWERER_A,
        "Approved answer on question about to be closed.",
        false,
    )
    .await
    .unwrap();
    qa::moderate_answer(&pool, GUILD_ID, ans_en.id, MOD_ID, "approved", None)
        .await
        .unwrap();

    // QA-13: Direct Forum reply cannot be toggled to anonymous at the DB layer.
    let forum_ans = qa::record_forum_reply(
        &pool,
        GUILD_ID,
        q_en.id,
        ANSWERER_B,
        9_300_001,
        "Direct forum reply message.",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        qa::set_answer_attribution(&pool, GUILD_ID, forum_ans.id, ANSWERER_B, false).await,
        Err(QaError::Validation(_))
    ));

    // Close q_en -> voting on ans_en must now fail with Conflict!
    qa::close_question(&pool, GUILD_ID, q_en.id, MOD_ID, "Resolved", None)
        .await
        .unwrap();
    assert!(matches!(
        qa::cast_vote(
            &pool,
            GUILD_ID,
            VOTER_ID,
            VoteTarget::Answer,
            ans_en.id,
            1,
            || true
        )
        .await,
        Err(QaError::Conflict(_))
    ));
}

#[tokio::test]
async fn qa_16_qa_17_hyg_03_ask_mod_reply_guards_pagination_and_audit() {
    let pool = test_pool().await;
    let state = make_state(pool.clone());
    let (mock, _server) = attach_mock_discord(&state).await;
    let app = api::build_router(state.clone());
    let mod_cookie =
        create_signed_session_cookie(&state, "wc-qa17-mod", MOD_ID, false, true, false).await;

    // 1. Ask-a-Mod inquiry with 5 messages -> test tail pagination + forward offset pagination (`QA-17`).
    let inq = ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_ID,
            author_id: AUTHOR_ID,
            author_name: "Author",
            topic: "question",
            subject: "Pagination & reply guard test",
            initial_message: "Message 1",
            parent_channel_id: CH_TEXT_HOST,
            thread_id: CH_ASK_MOD_THREAD,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    for i in 2..=5 {
        ask_mod::record_message(
            &pool,
            &NewAskModMessage {
                inquiry_id: inq.id,
                guild_id: GUILD_ID,
                discord_message_id: Some(9_400_000 + i),
                author_id: AUTHOR_ID,
                author_name: "Author",
                is_staff: false,
                via_dashboard: false,
                content: &format!("Message {i}"),
                attachments: vec![],
            },
        )
        .await
        .unwrap();
    }

    let (st, tail_page) = send_json(
        &app,
        "GET",
        &format!("/api/ask-mod/inquiries/{}?limit=2", inq.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tail_page["messages_total"], 5);
    assert_eq!(tail_page["total_count"], 5);
    assert_eq!(tail_page["offset"], 3);
    assert_eq!(tail_page["has_more"], true);
    assert_eq!(tail_page["messages"].as_array().unwrap().len(), 2);
    assert_eq!(tail_page["messages"][0]["content"], "Message 4");
    assert_eq!(tail_page["messages"][1]["content"], "Message 5");

    let (st, head_page) = send_json(
        &app,
        "GET",
        &format!(
            "/api/ask-mod/inquiries/{}?offset=0&limit=2&tail=false",
            inq.id
        ),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(head_page["offset"], 0);
    assert_eq!(head_page["has_more"], true);
    assert_eq!(head_page["messages"][0]["content"], "Message 1");
    assert_eq!(head_page["messages"][1]["content"], "Message 2");

    // 2. HYG-03 & QA-16: Web Ask-a-Mod staff reply posts without unlocking and writes admin_audit_logs.
    mock.channel_patches.lock().unwrap().clear();
    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/ask-mod/inquiries/{}/reply", inq.id),
        &mod_cookie,
        Some(json!({
            "content": "Moderator reply from dashboard.",
            "request_id": "4895161220b443258404b71b004513b0"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        mock.message_posts
            .lock()
            .unwrap()
            .iter()
            .any(|(ch, _)| *ch == CH_ASK_MOD_THREAD),
        "dashboard reply must post into the linked Ask a Mod Discord thread"
    );
    assert!(
        mock.channel_patches.lock().unwrap().is_empty(),
        "dashboard reply on active thread must not issue unlock PATCH"
    );
    // A lost HTTP acknowledgement must not cause a second Discord post or audit event.
    let post_count = mock.message_posts.lock().unwrap().len();
    let (st, replayed) = send_json(
        &app,
        "POST",
        &format!("/api/ask-mod/inquiries/{}/reply", inq.id),
        &mod_cookie,
        Some(json!({
            "content": "Moderator reply from dashboard.",
            "request_id": "4895161220b443258404b71b004513b0"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(replayed["content"], "Moderator reply from dashboard.");
    assert_eq!(mock.message_posts.lock().unwrap().len(), post_count);
    let (audit_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'moderation.ask_mod_replied'",
    )
    .bind(GUILD_ID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_count, 1);

    // 3. QA-16: Closing the inquiry blocks both DB `record_message(via_dashboard=true)` and HTTP reply!
    ask_mod::close_inquiry(&pool, GUILD_ID, inq.id, MOD_ID, true, Some("Done"))
        .await
        .unwrap();
    let blocked_msg = ask_mod::record_message(
        &pool,
        &NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_ID,
            discord_message_id: Some(9_400_999),
            author_id: MOD_ID,
            author_name: "Mod",
            is_staff: true,
            via_dashboard: true,
            content: "Late dashboard reply on closed inquiry",
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    assert!(blocked_msg.is_none());

    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/ask-mod/inquiries/{}/reply", inq.id),
        &mod_cookie,
        Some(json!({ "content": "Should fail on closed inquiry." })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 4. QA-17: Q&A question detail supports offset/limit pagination + total_count + has_more.
    let cat = qa::create_category(&pool, GUILD_ID, "Paged QA", None, 1, None, ADMIN_ID)
        .await
        .unwrap();
    let q = qa::ask_question(
        &pool,
        GUILD_ID,
        AUTHOR_ID,
        cat.id,
        "Question with many answers",
        "Testing offset/limit pagination on staff question detail.",
        &[],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_ID, q.id, MOD_ID, "approved", None)
        .await
        .unwrap();
    for i in 1..=5u64 {
        let a = qa::submit_answer(
            &pool,
            GUILD_ID,
            q.id,
            ANSWERER_A + i,
            &format!("Paged response body #{i}."),
            false,
        )
        .await
        .unwrap();
        qa::moderate_answer(&pool, GUILD_ID, a.id, MOD_ID, "approved", None)
            .await
            .unwrap();
    }

    let (st, p1) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}?limit=2&offset=0", q.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p1["answers_total"], 5);
    assert_eq!(p1["total_count"], 5);
    assert_eq!(p1["has_more"], true);
    assert_eq!(p1["answers"].as_array().unwrap().len(), 2);

    let (st, p3) = send_json(
        &app,
        "GET",
        &format!("/api/qa/questions/{}?limit=2&offset=4", q.id),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p3["has_more"], false);
    assert_eq!(p3["answers"].as_array().unwrap().len(), 1);
}

#[test]
fn qa_19_merge_qa_forum_applied_tags_preserves_unmanaged_tags() {
    let open_id = ForumTagId::new(1);
    let answered_id = ForumTagId::new(2);
    let qa_topic_old = ForumTagId::new(10);
    let qa_topic_new = ForumTagId::new(11);
    let manual_pinned = ForumTagId::new(900);
    let manual_event = ForumTagId::new(901);

    let managed: HashSet<ForumTagId> = [open_id, answered_id, qa_topic_old, qa_topic_new]
        .into_iter()
        .collect();

    // Existing thread has Open + old Q&A topic + two manually applied staff Forum tags.
    let existing = vec![open_id, qa_topic_old, manual_pinned, manual_event];
    let desired = vec![answered_id, qa_topic_new];

    let merged = merge_qa_forum_applied_tags(&existing, &managed, &desired);
    assert_eq!(
        merged,
        vec![answered_id, manual_pinned, manual_event, qa_topic_new],
        "status & Q&A topic tags must update while preserving unmanaged manual Forum tags"
    );

    // Enforces Discord's 5-tag thread cap while always preserving status tag + unmanaged tags.
    let extra_desired = vec![
        answered_id,
        ForumTagId::new(12),
        ForumTagId::new(13),
        ForumTagId::new(14),
        ForumTagId::new(15),
    ];
    let capped = merge_qa_forum_applied_tags(&existing, &managed, &extra_desired);
    assert_eq!(capped.len(), DISCORD_FORUM_MAX_APPLIED_TAGS);
    assert_eq!(capped[0], answered_id);
    assert!(capped.contains(&manual_pinned));
    assert!(capped.contains(&manual_event));
}
