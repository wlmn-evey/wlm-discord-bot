use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::all_commands;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::channel_locks::NewChannelLockEntry;
use wlm_discord_bot::db::moderation::ModerationLogFilter;
use wlm_discord_bot::db::sam::UpsertSamReport;
use wlm_discord_bot::db::warnings::FlagType;
use wlm_discord_bot::state::AppState;

async fn setup_test_pool() -> sqlx::SqlitePool {
    db::init_pool("sqlite::memory:")
        .await
        .expect("init in-memory sqlite pool")
}

fn build_local_admin_state(pool: sqlx::SqlitePool) -> AppState {
    let mut cfg = AppConfig::from_map(&std::collections::HashMap::new());
    cfg.guild_id = Some(999_001);
    cfg.dashboard_allow_unauthenticated_local = true;
    AppState::new(
        pool,
        cfg,
        vec![],
        tokio_util::sync::CancellationToken::new(),
    )
}

#[tokio::test]
async fn migration_0008_timed_and_thread_channel_locks_work() {
    let pool = setup_test_pool().await;
    let past = (Utc::now() - Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let future = (Utc::now() + Duration::minutes(30))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let saved_past = db::channel_locks::save_lock_snapshots_ext(
        &pool,
        10,
        101,
        500,
        &[NewChannelLockEntry {
            role_id: 10,
            had_overwrite: true,
            prev_allow: 1,
            prev_deny: 2,
        }],
        Some(&past),
        false,
    )
    .await
    .expect("save past lock");
    assert!(saved_past);

    let saved_thread = db::channel_locks::save_lock_snapshots_ext(
        &pool,
        10,
        102,
        501,
        &[NewChannelLockEntry {
            role_id: 0,
            had_overwrite: false,
            prev_allow: 0,
            prev_deny: 0,
        }],
        Some(&future),
        true,
    )
    .await
    .expect("save thread lock");
    assert!(saved_thread);

    let due = db::channel_locks::list_due_auto_unlocks(&pool, &now)
        .await
        .expect("list due auto unlocks");
    assert_eq!(due, vec![(10, 101)]);

    let all = db::channel_locks::list_locked_channels(&pool, 10)
        .await
        .expect("list locked channels");
    assert_eq!(all.len(), 2);
    let thread_row = all
        .iter()
        .find(|r| r.channel_id == 102)
        .expect("thread row");
    assert!(thread_row.is_thread);
    assert_eq!(thread_row.unlock_at.as_deref(), Some(future.as_str()));
}

#[tokio::test]
async fn warnings_persist_mod_log_message_ids_for_button_sync() {
    let pool = setup_test_pool().await;
    let warn_id = db::warnings::add_user_warning(
        &pool,
        77,
        2001,
        Some(3001),
        9001,
        "Please keep it friendly",
        FlagType::Yellow,
    )
    .await
    .expect("add warning");

    db::warnings::set_warning_log_message(&pool, 77, warn_id, 444_555, 888_999)
        .await
        .expect("save mod log message id");

    let fetched = db::warnings::get_warning_by_id(&pool, 77, warn_id)
        .await
        .expect("get warning")
        .expect("exists");
    assert_eq!(fetched.log_channel_id, Some(444_555));
    assert_eq!(fetched.log_message_id, Some(888_999));

    let deleted = db::warnings::soft_delete_warning(&pool, 77, warn_id)
        .await
        .expect("soft delete")
        .expect("returned");
    assert_eq!(deleted.log_channel_id, Some(444_555));
    assert_eq!(deleted.log_message_id, Some(888_999));
}

#[tokio::test]
async fn guild_notes_autocomplete_and_modlog_category_filters_work() {
    let pool = setup_test_pool().await;
    let n1 = db::notes::add_note(&pool, 55, 10, 20, "Alex", "Spoke in DMs about spam")
        .await
        .expect("add note 1");
    let _n2 = db::notes::add_note(&pool, 55, 11, 21, "Jordan", "Great community helper")
        .await
        .expect("add note 2");

    let by_text = db::notes::list_recent_guild_notes(&pool, 55, Some("spam"), 10)
        .await
        .expect("search notes by text");
    assert_eq!(by_text.len(), 1);
    assert_eq!(by_text[0].id, n1.id);

    let by_author = db::notes::list_recent_guild_notes(&pool, 55, Some("jordan"), 10)
        .await
        .expect("search notes by author");
    assert_eq!(by_author.len(), 1);
    assert_eq!(by_author[0].author_name, "Jordan");

    db::moderation::record_action(&pool, 55, "softban", Some(10), None, 20, "Spam raid")
        .await
        .expect("record softban");
    db::moderation::record_action(&pool, 55, "lock", None, Some(300), 20, "Cooldown")
        .await
        .expect("record lock");

    let (removals, rem_total) = db::moderation::list_actions_filtered(
        &pool,
        55,
        &ModerationLogFilter {
            category: Some("removals"),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .expect("filter removals");
    assert_eq!(rem_total, 1);
    assert_eq!(removals[0].action, "softban");

    let (channels, ch_total) = db::moderation::list_actions_filtered(
        &pool,
        55,
        &ModerationLogFilter {
            category: Some("channels"),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .expect("filter channels");
    assert_eq!(ch_total, 1);
    assert_eq!(channels[0].action, "lock");
}

#[tokio::test]
async fn sam_7d_baseline_and_digest_config_api_round_trip() {
    let pool = setup_test_pool().await;
    let gid = 999_001u64;

    // Seed two runs: one 8 days ago (score 90) and one today (score 65).
    let old_ts = (Utc::now() - Duration::days(8))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let old_run: (i64,) = sqlx::query_as(
        "INSERT INTO sam_appraisal_runs (guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at) VALUES (?, 1, 90.0, 0, 'test', ?) RETURNING id",
    )
    .bind(gid as i64)
    .bind(&old_ts)
    .fetch_one(&pool)
    .await
    .expect("insert old run");
    sqlx::query(
        "INSERT INTO sam_report_history (run_id, guild_id, channel_id, channel_name, category_name, health_score, message_count_14d, moderation_actions_14d, is_underutilized, recorded_at) VALUES (?, ?, 4242, 'general', 'Community', 90, 50, 0, 0, ?)",
    )
    .bind(old_run.0)
    .bind(gid as i64)
    .bind(&old_ts)
    .execute(&pool)
    .await
    .expect("insert old history point");

    db::sam::commit_appraisal_run(
        &pool,
        gid,
        "test",
        &[UpsertSamReport {
            channel_id: 4242,
            guild_id: gid,
            channel_name: "general".into(),
            category_name: "Community".into(),
            has_topic: true,
            has_pinned_messages: true,
            naming_convention_ok: true,
            permissions_ok: true,
            last_message_at: None,
            message_count_14d: 5,
            is_underutilized: true,
            moderation_actions_14d: 2,
            health_score: 65,
            updated_at: Utc::now().to_rfc3339(),
        }],
        &[4242],
        180,
    )
    .await
    .expect("commit current run");

    let base = db::sam::baseline_channel_scores_days_ago(&pool, gid, 7)
        .await
        .expect("baseline 7d");
    assert_eq!(base.get(&4242), Some(&90));

    let deleted = db::sam::delete_channel_report(&pool, gid, 4242)
        .await
        .expect("delete channel report");
    assert!(deleted);
    assert!(
        db::sam::get_report_by_channel(&pool, gid, 4242)
            .await
            .expect("get after delete")
            .is_none()
    );

    // Config API round-trip for sam_report_channel_id & sam_digest_cadence.
    let state = build_local_admin_state(pool);
    let app = api::build_router(state);

    let put_req = Request::builder()
        .method(Method::PUT)
        .uri("/api/config")
        .header("x-requested-with", "fetch")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{
                "welcome_graduation_threshold": 40,
                "pronoun_regex": "\\(([^)]+)\\)",
                "level_up_announcements": true,
                "sam_report_channel_id": "123456789012345678",
                "sam_digest_cadence": "alerts_only"
            }"#,
        ))
        .unwrap();
    let res = app.clone().oneshot(put_req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["sam_report_channel_id"], "123456789012345678");
    assert_eq!(json["sam_digest_cadence"], "alerts_only");

    // Reject invalid cadence
    let bad_req = Request::builder()
        .method(Method::PUT)
        .uri("/api/config")
        .header("x-requested-with", "fetch")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{
                "welcome_graduation_threshold": 40,
                "pronoun_regex": "\\(([^)]+)\\)",
                "sam_digest_cadence": "hourly"
            }"#,
        ))
        .unwrap();
    let bad_res = app.clone().oneshot(bad_req).await.unwrap();
    assert_eq!(bad_res.status(), StatusCode::BAD_REQUEST);

    // Reject non-off cadence when digest channel is cleared
    let missing_ch_req = Request::builder()
        .method(Method::PUT)
        .uri("/api/config")
        .header("x-requested-with", "fetch")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{
                "welcome_graduation_threshold": 40,
                "pronoun_regex": "\\(([^)]+)\\)",
                "sam_report_channel_id": "",
                "sam_digest_cadence": "daily"
            }"#,
        ))
        .unwrap();
    let missing_ch_res = app.oneshot(missing_ch_req).await.unwrap();
    assert_eq!(missing_ch_res.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn command_registry_respects_discord_context_menu_limits_and_includes_phase3() {
    let cmds = all_commands();
    let user_ctx_count = cmds
        .iter()
        .filter(|c| {
            matches!(
                c.context_menu_action,
                Some(poise::ContextMenuCommandAction::User(_))
            )
        })
        .count();
    let msg_ctx_count = cmds
        .iter()
        .filter(|c| {
            matches!(
                c.context_menu_action,
                Some(poise::ContextMenuCommandAction::Message(_))
            )
        })
        .count();
    let slash_names: Vec<&str> = cmds
        .iter()
        .filter(|c| c.slash_action.is_some())
        .map(|c| &*c.name)
        .collect();

    assert_eq!(
        user_ctx_count, 5,
        "Discord allows up to 5 user context menus"
    );
    assert_eq!(msg_ctx_count, 1, "Expected 1 message context menu");
    for expected in ["status", "waitingroom", "locks", "sam-digest"] {
        assert!(
            slash_names.contains(&expected),
            "Missing Phase 3 slash command /{expected}"
        );
    }
    let unique_slash: std::collections::HashSet<&str> = slash_names.iter().copied().collect();
    assert_eq!(
        unique_slash.len(),
        slash_names.len(),
        "Duplicate slash command names!"
    );
}
