use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Context, bail};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{PgPool, Row, SqlitePool, TypeInfo, ValueRef};

#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub tables_imported: BTreeMap<String, u64>,
    pub total_rows: u64,
}

/// Ordered in strict foreign-key dependency order so parent rows always exist before children.
/// `sessions` is intentionally omitted so staff re-authenticate freshly against PostgreSQL.
const IMPORT_TABLES: &[(&str, bool)] = &[
    ("users", true),
    ("level_role_rewards", false),
    ("activity", false),
    ("graduation_queue", false),
    ("warnings", true),
    ("moderation_logs", true),
    ("member_notes", true),
    ("channel_locks", false),
    ("tomato_stats", false),
    ("tomato_inventory", true),
    ("sam_reports", false),
    ("sam_appraisal_runs", true),
    ("sam_report_history", true),
    ("guild_settings", false),
    ("scheduled_job_runs", false),
    ("qa_settings", false),
    ("qa_categories", true),
    ("qa_tags", true),
    ("qa_questions", true),
    ("qa_question_tags", false),
    ("qa_answers", true),
    ("qa_votes", true),
    ("qa_escalation_log", true),
    ("qa_xp_awards", true),
];

/// Columns whose PostgreSQL type is `BOOLEAN` while legacy SQLite stored `INTEGER` (0/1).
const BOOLEAN_COLUMNS: &[(&str, &str)] = &[
    ("users", "is_approved"),
    ("warnings", "is_active"),
    ("channel_locks", "had_overwrite"),
    ("channel_locks", "is_thread"),
    ("tomato_stats", "claimed_starter"),
    ("tomato_stats", "opted_out"),
    ("tomato_stats", "basil_only"),
    ("sam_reports", "has_topic"),
    ("sam_reports", "has_pinned_messages"),
    ("sam_reports", "naming_convention_ok"),
    ("sam_reports", "permissions_ok"),
    ("sam_reports", "is_underutilized"),
    ("sam_report_history", "is_underutilized"),
    ("guild_settings", "level_up_announcements"),
    ("guild_settings", "level_up_overflow_only"),
    ("qa_settings", "enabled"),
    ("qa_settings", "escalation_enabled"),
    ("qa_settings", "xp_awards_enabled"),
    ("qa_categories", "enabled"),
    ("qa_questions", "show_author_name"),
    ("qa_answers", "show_author_name"),
    ("qa_answers", "is_accepted"),
];

fn is_boolean_col(table: &str, col: &str) -> bool {
    BOOLEAN_COLUMNS.contains(&(table, col))
}

async fn sqlite_existing_tables(pool: &SqlitePool) -> anyhow::Result<HashSet<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(n,)| n).collect())
}

async fn sqlite_table_columns(pool: &SqlitePool, table: &str) -> anyhow::Result<Vec<String>> {
    let pragma = format!("PRAGMA table_info(\"{table}\")");
    let rows = sqlx::query(sqlx::AssertSqlSafe(pragma))
        .fetch_all(pool)
        .await?;
    let mut cols = Vec::with_capacity(rows.len());
    for r in rows {
        let name: String = r.try_get("name")?;
        cols.push(name);
    }
    Ok(cols)
}

async fn pg_table_columns(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    table: &str,
) -> anyhow::Result<HashSet<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT column_name FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1",
    )
    .bind(table)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(|(c,)| c).collect())
}

async fn infer_sqlite_legacy_guild_id(
    sqlite_pool: &SqlitePool,
    existing_tables: &HashSet<String>,
) -> i64 {
    for table in [
        "guild_settings",
        "users",
        "member_notes",
        "warnings",
        "moderation_logs",
        "qa_settings",
    ] {
        if !existing_tables.contains(table) {
            continue;
        }
        let sql = format!(
            "SELECT guild_id FROM \"{table}\" WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1"
        );
        if let Ok(Some((gid,))) = sqlx::query_as::<_, (i64,)>(sqlx::AssertSqlSafe(sql))
            .fetch_optional(sqlite_pool)
            .await
            && gid > 0
        {
            return gid;
        }
    }
    0
}

/// Losslessly import all application data from a legacy SQLite `bot.db` into an already-migrated
/// PostgreSQL database inside a single transaction.
///
/// - Idempotent (`ON CONFLICT DO NOTHING`)
/// - Handles older pre-Q&A / pre-Busy-Awareness SQLite databases by intersecting columns
/// - Converts SQLite 0/1 integer flags to native PostgreSQL `BOOLEAN`
/// - Backfills `guild_id` and `scope_key` for newly guild/network-scoped tables from the legacy guild
/// - Resets every `BIGSERIAL` sequence (`setval`) so future inserts never collide with imported IDs
/// - Intentionally skips `sessions` so staff sign in cleanly on PostgreSQL
pub async fn import_sqlite_into_postgres(
    sqlite_path: &Path,
    pg_pool: &PgPool,
) -> anyhow::Result<ImportSummary> {
    if !sqlite_path.exists() {
        bail!("SQLite database file not found: {}", sqlite_path.display());
    }

    let sqlite_opts = SqliteConnectOptions::new()
        .filename(sqlite_path)
        .read_only(true);
    let sqlite_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(sqlite_opts)
        .await
        .with_context(|| format!("failed to open SQLite file {}", sqlite_path.display()))?;

    let existing_sqlite_tables = sqlite_existing_tables(&sqlite_pool).await?;
    let legacy_guild_id = infer_sqlite_legacy_guild_id(&sqlite_pool, &existing_sqlite_tables).await;
    let legacy_scope_key = format!("guild:{legacy_guild_id}");
    let mut pg_tx = pg_pool.begin().await?;
    let mut summary = ImportSummary::default();

    if legacy_guild_id > 0 {
        sqlx::query(
            r#"
            INSERT INTO guilds (guild_id, is_active, is_primary)
            VALUES ($1, TRUE, NOT EXISTS (SELECT 1 FROM guilds WHERE is_primary = TRUE))
            ON CONFLICT (guild_id) DO NOTHING
            "#,
        )
        .bind(legacy_guild_id)
        .execute(&mut *pg_tx)
        .await
        .context("failed registering imported legacy guild")?;
    }

    // `qa_questions.accepted_answer_id` references `qa_answers(id)` while `qa_answers.question_id`
    // references `qa_questions(id)`. Break the cycle by inserting `qa_questions` with NULL
    // `accepted_answer_id` and backfilling inside the same transaction right after `qa_answers`.
    let mut deferred_qa_accepted_answers: Vec<(i64, i64)> = Vec::new();

    for &(table, has_serial_id) in IMPORT_TABLES {
        if !existing_sqlite_tables.contains(table) {
            continue;
        }

        let sqlite_cols = sqlite_table_columns(&sqlite_pool, table).await?;
        let pg_cols = pg_table_columns(&mut pg_tx, table).await?;
        let common_cols: Vec<String> = sqlite_cols
            .into_iter()
            .filter(|c| pg_cols.contains(c))
            .collect();
        if common_cols.is_empty() {
            continue;
        }

        let inject_guild_id = pg_cols.contains("guild_id")
            && !common_cols.iter().any(|c| c == "guild_id")
            && matches!(
                table,
                "activity" | "graduation_queue" | "scheduled_job_runs"
            );
        let inject_scope_key = pg_cols.contains("scope_key")
            && !common_cols.iter().any(|c| c == "scope_key")
            && matches!(table, "tomato_stats" | "tomato_inventory");

        let select_col_list = common_cols
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let mut insert_cols = common_cols.clone();
        if inject_guild_id {
            insert_cols.push("guild_id".to_string());
        }
        if inject_scope_key {
            insert_cols.push("scope_key".to_string());
        }
        let insert_col_list = insert_cols
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");

        let select_sql = format!("SELECT {select_col_list} FROM \"{table}\"");
        let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql))
            .fetch_all(&sqlite_pool)
            .await
            .with_context(|| format!("failed reading SQLite table `{table}`"))?;

        let mut inserted_for_table = 0u64;
        for row in rows {
            let mut deferred_qa_id: Option<i64> = None;
            let mut deferred_accepted_answer_id: Option<i64> = None;

            let mut qb: sqlx::QueryBuilder<sqlx::Postgres> = sqlx::QueryBuilder::new(format!(
                "INSERT INTO \"{table}\" ({insert_col_list}) VALUES ("
            ));
            let mut sep = qb.separated(", ");
            for (idx, col_name) in common_cols.iter().enumerate() {
                let raw = row.try_get_raw(idx)?;
                if table == "qa_questions" && col_name == "accepted_answer_id" {
                    if !raw.is_null() {
                        let answer_id: i64 = row.try_get(idx)?;
                        deferred_accepted_answer_id = Some(answer_id);
                    }
                    sep.push_bind(Option::<i64>::None);
                    continue;
                }
                if table == "qa_questions" && col_name == "id" && !raw.is_null() {
                    let question_id: i64 = row.try_get(idx)?;
                    deferred_qa_id = Some(question_id);
                }
                if raw.is_null() {
                    if is_boolean_col(table, col_name) {
                        sep.push_bind(Option::<bool>::None);
                    } else {
                        let type_name = raw.type_info().name().to_ascii_uppercase();
                        match type_name.as_str() {
                            "INTEGER" => sep.push_bind(Option::<i64>::None),
                            "REAL" => sep.push_bind(Option::<f64>::None),
                            _ => sep.push_bind(Option::<String>::None),
                        };
                    }
                    continue;
                }

                if is_boolean_col(table, col_name) {
                    let val: i64 = row.try_get(idx)?;
                    sep.push_bind(val != 0);
                } else {
                    let type_name = raw.type_info().name().to_ascii_uppercase();
                    match type_name.as_str() {
                        "INTEGER" => {
                            let val: i64 = row.try_get(idx)?;
                            sep.push_bind(val);
                        }
                        "REAL" => {
                            let val: f64 = row.try_get(idx)?;
                            sep.push_bind(val);
                        }
                        _ => {
                            let val: String = row.try_get(idx)?;
                            sep.push_bind(val);
                        }
                    };
                }
            }
            if inject_guild_id {
                sep.push_bind(legacy_guild_id);
            }
            if inject_scope_key {
                sep.push_bind(legacy_scope_key.clone());
            }
            sep.push_unseparated(") ON CONFLICT DO NOTHING");

            let res = qb
                .build()
                .execute(&mut *pg_tx)
                .await
                .with_context(|| format!("failed inserting row into PostgreSQL `{table}`"))?;
            if res.rows_affected() > 0
                && let (Some(question_id), Some(answer_id)) =
                    (deferred_qa_id, deferred_accepted_answer_id)
            {
                deferred_qa_accepted_answers.push((question_id, answer_id));
            }
            inserted_for_table += res.rows_affected();
        }

        if has_serial_id {
            let seq_sql = format!(
                "SELECT setval(pg_get_serial_sequence('{table}', 'id'), \
                 COALESCE((SELECT MAX(id) FROM \"{table}\"), 1), \
                 (SELECT COUNT(*) > 0 FROM \"{table}\"))"
            );
            sqlx::query(sqlx::AssertSqlSafe(seq_sql))
                .execute(&mut *pg_tx)
                .await
                .with_context(|| format!("failed resetting sequence for `{table}`"))?;
        }

        if table == "qa_answers" && !deferred_qa_accepted_answers.is_empty() {
            for &(question_id, answer_id) in &deferred_qa_accepted_answers {
                sqlx::query(
                    "UPDATE qa_questions \
                     SET accepted_answer_id = $2 \
                     WHERE id = $1 \
                       AND EXISTS (SELECT 1 FROM qa_answers WHERE id = $2)",
                )
                .bind(question_id)
                .bind(answer_id)
                .execute(&mut *pg_tx)
                .await
                .with_context(|| {
                    format!(
                        "failed backfilling accepted_answer_id={answer_id} on qa_questions.id={question_id}"
                    )
                })?;
            }
            deferred_qa_accepted_answers.clear();
        }

        summary
            .tables_imported
            .insert(table.to_string(), inserted_for_table);
        summary.total_rows += inserted_for_table;
    }

    if legacy_guild_id > 0 {
        sqlx::query(
            r#"
            INSERT INTO tomato_splatted_states (guild_id, user_id, splatted_until)
            SELECT $1, user_id, splatted_until
            FROM tomato_stats
            WHERE scope_key = $2 AND splatted_until IS NOT NULL
            ON CONFLICT (guild_id, user_id) DO NOTHING
            "#,
        )
        .bind(legacy_guild_id)
        .bind(&legacy_scope_key)
        .execute(&mut *pg_tx)
        .await
        .context("failed backfilling tomato_splatted_states from imported tomato_stats")?;
    }

    pg_tx.commit().await?;
    sqlite_pool.close().await;
    Ok(summary)
}
