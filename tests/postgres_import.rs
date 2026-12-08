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

    // 2. Seed representative rows across core, levels/users, warnings, moderation_logs,
    //    channel_locks, tomato, SAM, Q&A (including explicit NULL nullable BIGINT/TEXT columns),
    //    and sessions (sessions must be skipped).
    let guild_id: i64 = 999_111_222;
    sqlx::query(
        "INSERT INTO guild_settings (guild_id, welcome_graduation_threshold, pronoun_regex, mod_log_channel_id, level_up_announcements, level_up_overflow_only, busy_mode) VALUES (?, NULL, NULL, NULL, 0, 1, 'gentle')",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    // Users / levels table with explicit NULL `last_xp_at` and boolean `is_approved`.
    sqlx::query(
        "INSERT INTO users (id, user_id, guild_id, xp, level, is_approved, notes, last_xp_at) VALUES (30, 1001, ?, 420, 3, 1, '', NULL)",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO level_role_rewards (guild_id, level, role_id, bonus_coins) VALUES (?, 5, 777005, 50)",
    )
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    // Warnings: channel flag with explicit NULL user_id/resolved_by/resolved_at/log_* AND
    // resolved member warning with explicit NULL channel_id.
    sqlx::query(
        "INSERT INTO warnings (id, guild_id, channel_id, user_id, moderator_id, reason, warning_type, is_active, resolved_by, resolved_at, log_channel_id, log_message_id)
         VALUES (51, ?, 555001, NULL, 2001, 'Legacy channel flag', 'yellow', 1, NULL, NULL, NULL, NULL),
                (52, ?, NULL, 1001, 2001, 'Legacy member warning', 'red', 0, 2002, '2026-11-15T12:00:00Z', 555002, 999001)",
    )
    .bind(guild_id)
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    // Moderation logs with alternating NULL channel_id and NULL target_user_id.
    sqlx::query(
        "INSERT INTO moderation_logs (id, guild_id, action, target_user_id, channel_id, moderator_id, reason)
         VALUES (61, ?, 'warn', 1001, NULL, 2001, 'Legacy warn log'),
                (62, ?, 'channel_lock', NULL, 555001, 2001, 'Legacy channel lock log')",
    )
    .bind(guild_id)
    .bind(guild_id)
    .execute(&sqlite_pool)
    .await
    .unwrap();

    // Channel locks: untimed channel lock (unlock_at = NULL) + timed thread lock.
    sqlx::query(
        "INSERT INTO channel_locks (guild_id, channel_id, role_id, had_overwrite, prev_allow, prev_deny, locked_by, unlock_at, is_thread)
         VALUES (?, 555001, ?, 1, 1024, 0, 2001, NULL, 0),
                (?, 555009, 0, 0, 0, 0, 2001, '2026-12-31T00:00:00Z', 1)",
    )
    .bind(guild_id)
    .bind(guild_id)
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
        "INSERT INTO tomato_stats (user_id, coins, tomatoes_thrown, opted_out, basil_only, next_milestone, last_daily_claim, fastest_dodge_ms) VALUES (1001, 250, 7, 0, 1, NULL, NULL, NULL)",
    )
    .execute(&sqlite_pool)
    .await
    .unwrap();

    // `sam_appraisal_runs.avg_score` is `REAL NOT NULL` in both SQLite and Postgres; seed both a
    // fractional score and a 0.0 boundary row.
    sqlx::query(
        "INSERT INTO sam_appraisal_runs (id, guild_id, channel_count, avg_score, underutilized_count, triggered_by)
         VALUES (15, ?, 2, 82.5, 1, 'legacy'),
                (16, ?, 0, 0.0, 0, 'legacy-empty')",
    )
    .bind(guild_id)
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

    // Seed both an answered question (cyclic FK `accepted_answer_id = 23`) and an unanswered
    // question with explicit NULL nullable BIGINT/TEXT columns (`accepted_answer_id = NULL`, etc.).
    sqlx::query(
        "INSERT INTO qa_questions (id, guild_id, author_id, title, body, category_id, status, show_author_name, vote_score, answer_count, accepted_answer_id, moderated_by, moderation_reason, closed_by, close_reason)
         VALUES (19, ?, 1001, 'How do pronouns work?', 'Please explain the waiting room flow.', 7, 'approved', 0, 3, 1, 23, 2001, 'Looks helpful', NULL, NULL),
                (20, ?, 1001, 'Unanswered question?', 'Testing explicit NULL columns.', 7, 'approved', 1, 0, 0, NULL, NULL, NULL, NULL, NULL)",
    )
    .bind(guild_id)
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
    assert!(report.total_rows >= 16);

    // 4. Verify data integrity, native booleans, explicit NULL columns, and session exclusion.
    let settings = db::settings::get_guild_settings(&pg_pool, guild_id as u64)
        .await
        .unwrap()
        .expect("guild_settings row should exist");
    assert!(!settings.level_up_announcements);
    assert!(settings.level_up_overflow_only);
    assert_eq!(settings.busy_mode, "gentle");
    assert_eq!(settings.welcome_graduation_threshold, None);
    assert_eq!(settings.pronoun_regex, None);
    assert_eq!(settings.mod_log_channel_id, None);

    // Verify users (levels/XP) and level_role_rewards.
    let (user_xp, user_level, user_approved, user_last_xp): (i64, i64, bool, Option<String>) =
        sqlx::query_as(
            "SELECT xp, level, is_approved, last_xp_at FROM users WHERE guild_id = $1 AND user_id = 1001",
        )
        .bind(guild_id)
        .fetch_one(&pg_pool)
        .await
        .unwrap();
    assert_eq!(user_xp, 420);
    assert_eq!(user_level, 3);
    assert!(user_approved);
    assert_eq!(user_last_xp, None);

    let rewards = db::levels::list_level_role_rewards(&pg_pool, guild_id as u64)
        .await
        .unwrap();
    assert_eq!(rewards.len(), 1);
    assert_eq!(rewards[0].level, 5);
    assert_eq!(rewards[0].role_id, 777_005);
    assert_eq!(rewards[0].bonus_coins, 50);

    // Verify warnings (explicit NULL user_id on channel flag + NULL channel_id on member warning).
    let w51 = db::warnings::get_warning_by_id(&pg_pool, guild_id as u64, 51)
        .await
        .unwrap()
        .expect("warning 51 should be imported");
    assert_eq!(w51.channel_id, Some(555_001));
    assert_eq!(w51.user_id, None);
    assert!(w51.is_active);
    assert_eq!(w51.resolved_by, None);
    assert_eq!(w51.resolved_at, None);
    assert_eq!(w51.log_channel_id, None);

    let w52 = db::warnings::get_warning_by_id(&pg_pool, guild_id as u64, 52)
        .await
        .unwrap()
        .expect("warning 52 should be imported");
    assert_eq!(w52.channel_id, None);
    assert_eq!(w52.user_id, Some(1001));
    assert!(!w52.is_active);
    assert_eq!(w52.resolved_by, Some(2002));
    assert_eq!(w52.resolved_at.as_deref(), Some("2026-11-15T12:00:00Z"));

    // Verify moderation_logs with alternating NULL channel_id / target_user_id.
    let mod_rows: Vec<(i64, String, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT id, action, target_user_id, channel_id FROM moderation_logs WHERE guild_id = $1 ORDER BY id ASC",
    )
    .bind(guild_id)
    .fetch_all(&pg_pool)
    .await
    .unwrap();
    assert_eq!(
        mod_rows,
        vec![
            (61, "warn".to_string(), Some(1001), None),
            (62, "channel_lock".to_string(), None, Some(555_001)),
        ]
    );

    // Verify channel_locks (native booleans + NULL vs non-NULL unlock_at).
    let lock_rows: Vec<(i64, bool, bool, Option<String>)> = sqlx::query_as(
        "SELECT channel_id, had_overwrite, is_thread, unlock_at FROM channel_locks WHERE guild_id = $1 ORDER BY channel_id ASC",
    )
    .bind(guild_id)
    .fetch_all(&pg_pool)
    .await
    .unwrap();
    assert_eq!(
        lock_rows,
        vec![
            (555_001, true, false, None),
            (
                555_009,
                false,
                true,
                Some("2026-12-31T00:00:00Z".to_string())
            ),
        ]
    );

    // Verify SAM appraisal runs (both fractional and 0.0 REAL values).
    let sam_scores: Vec<(i64, f64)> = sqlx::query_as(
        "SELECT id, avg_score FROM sam_appraisal_runs WHERE guild_id = $1 ORDER BY id ASC",
    )
    .bind(guild_id)
    .fetch_all(&pg_pool)
    .await
    .unwrap();
    assert_eq!(sam_scores, vec![(15, 82.5), (16, 0.0)]);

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
    assert_eq!(stats.next_milestone, None);
    assert_eq!(stats.fastest_dodge_ms, None);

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

    let q_unanswered = db::qa::get_question(&pg_pool, guild_id as u64, 20)
        .await
        .unwrap()
        .unwrap();
    assert!(q_unanswered.show_author_name);
    assert_eq!(q_unanswered.accepted_answer_id, None);
    assert_eq!(q_unanswered.moderated_by, None);
    assert_eq!(q_unanswered.moderation_reason, None);
    assert_eq!(q_unanswered.closed_by, None);
    assert_eq!(q_unanswered.close_reason, None);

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

    // 6. BIGSERIAL sequences were reset so inserting new rows allocates IDs past imported maxima.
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
        "expected member_notes sequence > 42, got {}",
        new_note.id
    );

    let new_warning_id = db::warnings::add_channel_warning(
        &pg_pool,
        guild_id as u64,
        555_001,
        2001,
        "Post-migration warning",
        db::warnings::FlagType::Yellow,
    )
    .await
    .unwrap();
    assert!(
        new_warning_id > 52,
        "expected warnings sequence > 52, got {new_warning_id}"
    );

    let new_mod_id = db::moderation::record_action(
        &pg_pool,
        guild_id as u64,
        "warn",
        Some(1001),
        None,
        2001,
        "Post-migration mod log",
    )
    .await
    .unwrap();
    assert!(
        new_mod_id > 62,
        "expected moderation_logs sequence > 62, got {new_mod_id}"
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
