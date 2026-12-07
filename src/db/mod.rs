pub mod activity;
pub mod admin_audit;
pub mod announcements;
pub mod ask_mod;
pub mod automod;
pub mod channel_locks;
pub mod donations;
pub mod flag_abuse;
pub mod goose;
pub mod graduations;
pub mod guilds;
#[cfg(feature = "sqlite-import")]
pub mod import_sqlite;
pub mod jobs;
pub mod levels;
pub mod moderation;
pub mod moderation_cases;
pub mod networks;
pub mod notes;
pub mod onboarding;
pub mod privacy;
pub mod profiles;
pub mod qa;
pub mod sam;
pub mod sessions;
pub mod settings;
pub mod suggestions;
pub mod tomato;
pub mod warnings;
pub mod xp_ledger;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use chrono::Utc;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::AsyncWriteExt;
use url::Url;

/// Escape SQL `LIKE` / `ILIKE` pattern metacharacters (`\`, `%`, `_`) using `\` as the escape char.
/// Pair with `ESCAPE '\'` in SQL predicates.
pub fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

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

/// Persistent application tables included in consistent, sanitized logical JSON backups
/// executed inside a single `REPEATABLE READ` read-only PostgreSQL transaction.
/// Sensitive/ephemeral tables listed in [`BACKUP_EXCLUDED_TABLES`] are intentionally omitted.
pub const BACKUP_TABLES: &[&str] = &[
    "community_networks",
    "guilds",
    "users",
    "level_role_rewards",
    "level_coin_rewards_claimed",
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
    "tomato_splatted_states",
    "goose_settings",
    "goose_rampages",
    "goose_actions",
    "goose_arsenal",
    "goose_activity",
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
    "qa_deleted_forum_messages",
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
    "scheduled_messages",
    "profile_birthday_settings",
    "member_profiles",
    "birthday_announcement_log",
    "xp_ledger",
    "xp_settings",
    "xp_role_multipliers",
    "self_role_groups",
    "self_role_options",
    "onboarding_census_settings",
    "onboarding_census_categories",
    "onboarding_census_options",
    "onboarding_census_responses",
    "welcome_queue_items",
    "onboarding_checkin_settings",
    "onboarding_checkin_dms",
    "public_leaderboard_settings",
    "safety_flag_settings",
    "safety_flag_restrictions",
    "safety_flag_abuse_events",
    "admin_audit_logs",
];

/// Tables intentionally excluded from logical JSON backups because they store live
/// authentication tokens, webhook credentials, or short-lived verification/confirmation secrets
/// that must never leave the database inside downloaded snapshots:
/// - `sessions`: live staff/member dashboard session tokens
/// - `session_guild_access`: ephemeral per-session guild capability snapshots tied to `sessions`
/// - `session_guild_revocations`: ephemeral per-session guild revocation markers tied to `sessions`
/// - `goose_rampage_webhooks`: ephemeral Discord webhook tokens for active goose rampages
/// - `donation_claim_challenges`: short-lived 6-digit email verification challenges
/// - `xp_guild_reset_tokens`: live plaintext confirmation tokens for two-step guild XP resets
pub const BACKUP_EXCLUDED_TABLES: &[&str] = &[
    "sessions",
    "session_guild_access",
    "session_guild_revocations",
    "goose_rampage_webhooks",
    "donation_claim_challenges",
    "xp_guild_reset_tokens",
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
        let parsed: serde_json::Value = serde_json::from_str(&raw_json)
            .with_context(|| format!("failed to parse JSON export for table `{table}`"))?;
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

    // Write atomically to a sibling temp file created directly with 0o600 permissions so
    // PII-containing snapshots are never world-readable even briefly (no chmod TOCTOU).
    let parent_dir = dest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = dest_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("wlm-backup.json");
    let tmp_path = parent_dir.join(format!(
        ".{file_name}.tmp.{}.{:08x}",
        std::process::id(),
        rand::random::<u32>()
    ));

    let write_result: anyhow::Result<()> = async {
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp_path)
            .await
            .with_context(|| format!("failed to create backup temp file {:?}", tmp_path))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .await
                .with_context(|| format!("failed to enforce 0600 permissions on {:?}", tmp_path))?;
        }

        file.write_all(&bytes)
            .await
            .with_context(|| format!("failed to write backup data to {:?}", tmp_path))?;
        file.sync_all()
            .await
            .with_context(|| format!("failed to flush backup temp file {:?}", tmp_path))?;
        drop(file);

        tokio::fs::rename(&tmp_path, dest_path)
            .await
            .with_context(|| {
                format!(
                    "failed to atomically move backup file {:?} to {:?}",
                    tmp_path, dest_path
                )
            })?;
        Ok(())
    }
    .await;

    if let Err(err) = write_result {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::escape_like_pattern;

    #[test]
    fn escape_like_pattern_neutralizes_wildcards_and_escape_char() {
        assert_eq!(escape_like_pattern("plain"), "plain");
        assert_eq!(escape_like_pattern(r"100%_a\b"), r"100\%\_a\\b");
        assert_eq!(escape_like_pattern("%the%"), r"\%the\%");
    }
}
