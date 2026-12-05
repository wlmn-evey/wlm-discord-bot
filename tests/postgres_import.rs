#[cfg(feature = "sqlite-import")]
mod common;

#[cfg(feature = "sqlite-import")]
use std::path::Path;

#[cfg(feature = "sqlite-import")]
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use wlm_discord_bot::db;
#[cfg(feature = "sqlite-import")]
use wlm_discord_bot::db::import_sqlite::import_sqlite_into_postgres;

#[cfg(feature = "sqlite-import")]
use common::{TempPathGuard, test_pool};

#[cfg(feature = "sqlite-import")]
#[tokio::test]
async fn sqlite_to_postgres_importer_migrates_all_domains_idempotently() {
    let pg_pool = test_pool().await;

    let sqlite_guard = TempPathGuard(std::env::temp_dir().join(format!(
        "wlm-legacy-import-{}-{:x}.db",
        std::process::id(),
        rand::random::<u32>()
    )));
    let sqlite_path = sqlite_guard.path().to_path_buf();

    // 1. Build a real legacy SQLite database using the archived SQLite migrations.
    let sqlite_opts = SqliteConnectOptions::new()
        .filename(&sqlite_path)
        .create_if_missing(true);
    let sqlite_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(sqlite_opts)
        .await
        .expect("open temp sqlite db");

    let migrator = sqlx::migrate::Migrator::new(Path::new("./migrations_sqlite"))
        .await
        .expect("load legacy sqlite migrations");
    migrator
        .run(&sqlite_pool)
        .await
        .expect("run legacy sqlite migrations");

    // 2. Seed representative rows across core, tomato, SAM, Q&A, and sessions (sessions must be skipped).
    let guild_id: i64 = 999_111_222;
    sqlx::query(
        "INSERT INTO guild_settings (guild_id, level_up_announcements, level_up_overflow_only, busy_mode) VALUES (?, 0, 1, 'gentle')",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO member_notes (id, guild_id, user_id, author_id, author_name, content) VALUES (42, ?, 1001, 2001, 'Mod#0001', 'Legacy migrated note')",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO tomato_stats (user_id, coins, tomatoes_thrown, opted_out, basil_only) VALUES (1001, 250, 7, 0, 1)",
    )
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO sam_appraisal_runs (id, guild_id, channel_count, avg_score, underutilized_count, triggered_by) VALUES (15, ?, 2, 82.5, 1, 'legacy')",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO sam_report_history (run_id, guild_id, channel_id, channel_name, category_name, health_score, message_count_14d, moderation_actions_14d, is_underutilized) VALUES (15, ?, 555001, 'general', 'Community', 85, 42, 0, 1)",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO qa_categories (id, guild_id, slug, name, display_order, enabled, created_by) VALUES (7, ?, 'support', 'Support', 1, 1, 2001)",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO qa_questions (id, guild_id, author_id, title, body, category_id, status, show_author_name, vote_score, answer_count, accepted_answer_id) VALUES (19, ?, 1001, 'How do pronouns work?', 'Please explain the waiting room flow.', 7, 'approved', 0, 3, 1, 23)",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO qa_answers (id, guild_id, question_id, author_id, body, status, show_author_name, is_accepted) VALUES (23, ?, 19, 2001, 'Tap a pronoun button in the waiting room!', 'approved', 1, 1)",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO sessions (id, public_id, user_id, username, display_name, is_admin, is_moderator, is_welcome_wagon, expires_at) VALUES ('do-not-migrate-secret', 'pub-1', 2001, 'admin', 'Admin', 1, 1, 1, '2099-01-01T00:00:00Z')",
    )
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlite_pool.close().await;

    // 3. Import into PostgreSQL.
    let report = import_sqlite_into_postgres(&sqlite_path, &pg_pool)
        .await
        .expect("import should succeed");
    assert!(report.total_rows >= 8);

    // 4. Verify data integrity, native booleans, and session exclusion.
    let settings = db::settings::get_guild_settings(&pg_pool, guild_id as u64)
        .await
        .unwrap()
        .expect("guild_settings row should exist");
    assert!(!settings.level_up_announcements);
    assert!(settings.level_up_overflow_only);
    assert_eq!(settings.busy_mode, "gentle");

    let notes = db::notes::list_notes(&pg_pool, guild_id as u64, 1001, 10, 0)
        .await
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].id, 42);
    assert_eq!(notes[0].content, "Legacy migrated note");

    let stats = db::tomato::get_stats(&pg_pool, &format!("guild:{guild_id}"), 1001)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats.coins, 250);
    assert!(!stats.opted_out);
    assert!(stats.basil_only);

    let q = db::qa::get_question(&pg_pool, guild_id as u64, 19)
        .await
        .unwrap()
        .unwrap();
    assert!(!q.show_author_name);
    assert_eq!(q.title, "How do pronouns work?");
    assert_eq!(
        q.accepted_answer_id,
        Some(23),
        "accepted_answer_id must survive cyclic FK import intact"
    );

    let (answers, total) = db::qa::list_answers(&pg_pool, guild_id as u64, 19, true, 10, 0)
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(answers.len(), 1);
    assert!(answers[0].show_author_name);
    assert!(answers[0].is_accepted);

    let (session_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions")
        .fetch_one(&pg_pool)
        .await
        .unwrap();
    assert_eq!(session_count, 0, "sessions must never be migrated");

    // 5. Idempotency: re-running inserts 0 new rows and does not error.
    let second = import_sqlite_into_postgres(&sqlite_path, &pg_pool)
        .await
        .expect("re-running import should be idempotent");
    assert_eq!(second.total_rows, 0);

    let q_after = db::qa::get_question(&pg_pool, guild_id as u64, 19)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q_after.accepted_answer_id, Some(23));

    // 6. BIGSERIAL sequences were reset so inserting a new note allocates id > 42.
    let new_note = db::notes::add_note(
        &pg_pool,
        guild_id as u64,
        1001,
        2001,
        "Mod#0001",
        "Post-migration note",
    )
    .await
    .unwrap();
    assert!(
        new_note.id > 42,
        "expected sequence > 42, got {}",
        new_note.id
    );

    drop(sqlite_guard);
}

#[test]
fn redact_database_url_hides_credentials() {
    assert_eq!(
        db::redact_database_url("postgres://wlm:super_secret_pw@db.example.com:5432/wlm_bot"),
        "postgres://wlm:***@db.example.com:5432/wlm_bot"
    );
    assert_eq!(
        db::redact_database_url("postgres://127.0.0.1:5432/wlm_bot"),
        "postgres://127.0.0.1:5432/wlm_bot"
    );
}
