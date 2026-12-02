pub mod activity;
pub mod ask_mod;
pub mod automod;
pub mod channel_locks;
pub mod donations;
pub mod goose;
pub mod graduations;
pub mod import_sqlite;
pub mod jobs;
pub mod levels;
pub mod moderation;
pub mod moderation_cases;
pub mod notes;
pub mod privacy;
pub mod qa;
pub mod sam;
pub mod sessions;
pub mod settings;
pub mod suggestions;
pub mod tomato;
pub mod warnings;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use chrono::Utc;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use url::Url;

/// Mask credentials in a `postgres://` URL before logging.
pub fn redact_database_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut parsed) => {
            if parsed.password().is_some() {
                let _ = parsed.set_password(Some("***"));
            }
            parsed.to_string()
        }
        Err(_) => "[redacted-database-url]".to_string(),
    }
}

/// Initialize the PostgreSQL connection pool and run embedded migrations.
/// Supports both local/Docker connections (`sslmode=disable` / `prefer`) and managed cloud
/// PostgreSQL (`sslmode=require` / `verify-full`) automatically via `DATABASE_URL`.
pub async fn init_pool(database_url: &str) -> anyhow::Result<PgPool> {
    let options = PgConnectOptions::from_str(database_url)
        .with_context(|| {
            format!(
                "invalid DATABASE_URL: {}",
                redact_database_url(database_url)
            )
        })?
        .application_name("wlm-discord-bot");

    let pool = PgPoolOptions::new()
        .max_connections(16)
        .min_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(300))
        .test_before_acquire(true)
        .connect_with(options)
        .await
        .context("failed to connect to PostgreSQL database")?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("failed to run PostgreSQL database migrations")?;

    Ok(pool)
}

/// Consistent, sanitized logical JSON backup executed inside a single `REPEATABLE READ`
/// read-only PostgreSQL transaction. Live authentication `sessions` rows are intentionally
/// omitted so raw session tokens never leave the server inside downloaded backups.
const BACKUP_TABLES: &[&str] = &[
    "users",
    "level_role_rewards",
    "activity",
    "graduation_queue",
    "warnings",
    "moderation_logs",
    "moderation_case_comments",
    "moderation_appeals",
    "temp_bans",
    "moderation_templates",
    "automod_rules",
    "escalation_tiers",
    "raid_mode_state",
    "member_notes",
    "channel_locks",
    "tomato_stats",
    "tomato_inventory",
    "goose_settings",
    "goose_rampages",
    "goose_actions",
    "goose_arsenal",
    "sam_reports",
    "sam_appraisal_runs",
    "sam_report_history",
    "guild_settings",
    "scheduled_job_runs",
    "qa_settings",
    "qa_categories",
    "qa_tags",
    "qa_questions",
    "qa_question_tags",
    "qa_answers",
    "qa_votes",
    "qa_escalation_log",
    "qa_xp_awards",
    "suggestion_settings",
    "suggestions",
    "suggestion_votes",
    "ask_mod_settings",
    "ask_mod_threads",
    "ask_mod_messages",
    "processing_restrictions",
    "privacy_consents",
    "data_subject_requests",
    "dsr_compliance_archive",
    "privacy_settings",
    "donation_settings",
    "donation_records",
    "donor_member_links",
    "donation_webhook_events",
    "donation_reconciliation_runs",
    "donation_claim_audit_events",
];

pub async fn create_online_backup(pool: &PgPool, dest_path: &Path) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .context("failed to start repeatable-read backup transaction")?;

    let mut tables = serde_json::Map::new();
    for &table in BACKUP_TABLES {
        // Every table name comes from the static allowlist `BACKUP_TABLES` above.
        let sql = format!(
            "SELECT COALESCE(json_agg(row_to_json(t)), '[]'::json)::text FROM \"{table}\" t"
        );
        let raw_json: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&mut *tx)
            .await
            .with_context(|| format!("failed to export table `{table}`"))?;
        let parsed: serde_json::Value =
            serde_json::from_str(&raw_json).unwrap_or_else(|_| serde_json::Value::Array(vec![]));
        tables.insert(table.to_string(), parsed);
    }

    tx.commit().await?;

    let payload = serde_json::json!({
        "format": "wlm-discord-bot-postgres-backup-v1",
        "exported_at": Utc::now().to_rfc3339(),
        "sessions_excluded": true,
        "tables": tables,
    });
    let bytes = serde_json::to_vec_pretty(&payload)?;
    tokio::fs::write(dest_path, &bytes)
        .await
        .with_context(|| format!("failed to write backup file {:?}", dest_path))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(dest_path, std::fs::Permissions::from_mode(0o600)).await;
    }

    Ok(())
}
