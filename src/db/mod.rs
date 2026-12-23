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
pub mod rehearsal;
pub mod sam;
pub mod sessions;
pub mod settings;
pub mod step_up;
pub mod suggestions;
pub mod tomato;
pub mod waiting;
pub mod warnings;
pub mod xp_ledger;

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use chrono::Utc;
use futures_util::TryStreamExt;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncWriteExt, BufWriter};
use url::Url;

pub(crate) struct TempBackupFile(pub PathBuf);

impl Drop for TempBackupFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(crate) fn backup_staging_dir(log_dir: &str) -> PathBuf {
    let base = if log_dir.trim().is_empty() {
        std::env::temp_dir()
    } else {
        PathBuf::from(log_dir)
    };
    base.join(".wlm-backups-tmp")
}

/// Remove old snapshots left by a terminated process from the private backup directory.
pub async fn prune_abandoned_backups(log_dir: &str) -> std::io::Result<()> {
    let mut entries = match tokio::fs::read_dir(backup_staging_dir(log_dir)).await {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_snapshot = name.starts_with("wlm-backup-") && name.ends_with(".json");
        let is_partial = name.starts_with(".wlm-backup-") && name.contains(".json.tmp.");
        if (is_snapshot || is_partial) && entry.file_type().await?.is_file() {
            let modified = entry.metadata().await?.modified()?;
            if modified
                .elapsed()
                .is_ok_and(|age| age >= Duration::from_secs(86_400))
            {
                tokio::fs::remove_file(entry.path()).await?;
            }
        }
    }
    Ok(())
}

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

pub const POOL_MIN_CONNECTIONS: u32 = 1;
pub const POOL_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);
pub const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
pub const POOL_MAX_LIFETIME: Duration = Duration::from_secs(1800);

/// Build the standard PostgreSQL pool options with `test_before_acquire(false)`,
/// `max_lifetime(1800s)`, and `max_connections` clamped to `4..=40`.
pub fn build_pool_options(max_connections: u32) -> PgPoolOptions {
    let clamped_max = max_connections.clamp(
        crate::config::MIN_DB_MAX_CONNECTIONS,
        crate::config::MAX_DB_MAX_CONNECTIONS,
    );
    PgPoolOptions::new()
        .max_connections(clamped_max)
        .min_connections(POOL_MIN_CONNECTIONS)
        .acquire_timeout(POOL_ACQUIRE_TIMEOUT)
        .idle_timeout(POOL_IDLE_TIMEOUT)
        .max_lifetime(POOL_MAX_LIFETIME)
        .test_before_acquire(false)
}

/// Initialize the PostgreSQL connection pool and run embedded migrations.
/// Honors `DB_MAX_CONNECTIONS` from the environment (default `16`, validated `4..=40`).
/// Supports both local/Docker connections (`sslmode=disable` / `prefer`) and managed cloud
/// PostgreSQL (`sslmode=require` / `verify-full`) automatically via `DATABASE_URL`.
pub async fn init_pool(database_url: &str) -> anyhow::Result<PgPool> {
    let max_connections = crate::config::resolve_db_max_connections_from_env();
    init_pool_with_max_connections(database_url, max_connections).await
}

/// Initialize the PostgreSQL connection pool using `AppConfig`'s `database_url` and
/// validated `db_max_connections`, then run embedded migrations.
pub async fn init_pool_for_config(config: &crate::config::AppConfig) -> anyhow::Result<PgPool> {
    init_pool_with_max_connections(&config.database_url, config.db_max_connections).await
}

/// Initialize the PostgreSQL connection pool with an explicit `max_connections` bound
/// (clamped to `4..=40`) and run embedded migrations.
pub async fn init_pool_with_max_connections(
    database_url: &str,
    max_connections: u32,
) -> anyhow::Result<PgPool> {
    let options = PgConnectOptions::from_str(database_url)
        .with_context(|| {
            format!(
                "invalid DATABASE_URL: {}",
                redact_database_url(database_url)
            )
        })?
        .application_name("wlm-discord-bot");

    let pool = build_pool_options(max_connections)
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
    "automod_rule_proposals",
    "escalation_tiers",
    "raid_mode_state",
    "member_notes",
    "channel_locks",
    "tomato_stats",
    "tomato_inventory",
    "tomato_splatted_states",
    "tomato_duel_escrows",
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
    "onboarding_backfill_jobs",
    "rehearsal_staged_actions",
    "rehearsal_shadow_events",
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
/// - `step_up_confirmation_tokens`: short-lived SHA-256 hashed step-up confirmation challenges for destructive admin mutations
pub const BACKUP_EXCLUDED_TABLES: &[&str] = &[
    "sessions",
    "session_guild_access",
    "session_guild_revocations",
    "goose_rampage_webhooks",
    "donation_claim_challenges",
    "xp_guild_reset_tokens",
    "step_up_confirmation_tokens",
    // Live Discord work and receipts must never be replayed from a dashboard export.
    "ask_mod_reply_requests",
    "onboarding_backfill_targets",
    "onboarding_census_role_grants",
    "privacy_discord_cleanup",
];

/// Stream a consistent logical JSON backup of all [`BACKUP_TABLES`] directly to `dest_path`
/// inside a single `REPEATABLE READ` read-only PostgreSQL transaction.
/// Rows are streamed row-by-row via `row_to_json(t)::text` into a 64 KiB `BufWriter` backed by
/// an atomic `0o600` sibling staging file so peak Rust heap usage remains O(single row).
pub async fn create_online_backup(pool: &PgPool, dest_path: &Path) -> anyhow::Result<()> {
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

    // Acquire the file and its cleanup guard together, before the first cancellable await.
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts
        .open(&tmp_path)
        .with_context(|| format!("failed to create backup temp file {tmp_path:?}"))?;
    let _partial = TempBackupFile(tmp_path.clone());
    let file = tokio::fs::File::from_std(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .await
            .with_context(|| format!("failed to enforce 0600 permissions on {:?}", tmp_path))?;
    }

    let mut writer = BufWriter::with_capacity(64 * 1024, file);

    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .context("failed to start repeatable-read backup transaction")?;

    let exported_at_json = serde_json::to_string(&Utc::now().to_rfc3339())?;
    let header = format!(
        "{{\"format\":\"wlm-discord-bot-postgres-backup-v1\",\"exported_at\":{exported_at_json},\"sessions_excluded\":true,\"tables\":{{"
    );
    writer
        .write_all(header.as_bytes())
        .await
        .with_context(|| format!("failed to write backup header to {:?}", tmp_path))?;

    for (table_idx, &table) in BACKUP_TABLES.iter().enumerate() {
        if table_idx > 0 {
            writer
                .write_all(b",")
                .await
                .with_context(|| format!("failed to write table separator to {:?}", tmp_path))?;
        }
        // Every table name comes from the static allowlist `BACKUP_TABLES` above.
        let table_key = serde_json::to_string(table)?;
        writer
            .write_all(table_key.as_bytes())
            .await
            .with_context(|| format!("failed to write table key `{table}` to {:?}", tmp_path))?;
        writer.write_all(b":[").await.with_context(|| {
            format!(
                "failed to write table start for `{table}` to {:?}",
                tmp_path
            )
        })?;

        let sql = format!("SELECT row_to_json(t)::text FROM \"{table}\" t");
        {
            let mut rows = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .persistent(false)
                .fetch(&mut *tx);
            let mut first_row = true;
            while let Some(row_json) = rows
                .try_next()
                .await
                .with_context(|| format!("failed to export table `{table}`"))?
            {
                if !first_row {
                    writer.write_all(b",").await.with_context(|| {
                        format!(
                            "failed to write row separator for table `{table}` to {:?}",
                            tmp_path
                        )
                    })?;
                }
                first_row = false;
                writer
                    .write_all(row_json.as_bytes())
                    .await
                    .with_context(|| {
                        format!("failed to write row for table `{table}` to {:?}", tmp_path)
                    })?;
            }
        }

        writer.write_all(b"]").await.with_context(|| {
            format!("failed to write table end for `{table}` to {:?}", tmp_path)
        })?;
    }

    // Release the REPEATABLE READ snapshot and database connection before syncing disk.
    tx.commit().await?;

    writer
        .write_all(b"}}")
        .await
        .with_context(|| format!("failed to write backup footer to {:?}", tmp_path))?;
    writer
        .flush()
        .await
        .with_context(|| format!("failed to flush backup writer for {:?}", tmp_path))?;
    let file = writer.into_inner();
    file.sync_all()
        .await
        .with_context(|| format!("failed to sync backup temp file {:?}", tmp_path))?;
    drop(file);

    std::fs::rename(&tmp_path, dest_path)
        .with_context(|| format!("failed to move backup from {tmp_path:?} to {dest_path:?}"))
}

#[cfg(test)]
mod tests {
    use super::{
        POOL_ACQUIRE_TIMEOUT, POOL_IDLE_TIMEOUT, POOL_MAX_LIFETIME, POOL_MIN_CONNECTIONS,
        build_pool_options, escape_like_pattern,
    };
    use crate::config::{MAX_DB_MAX_CONNECTIONS, MIN_DB_MAX_CONNECTIONS};

    #[test]
    fn escape_like_pattern_neutralizes_wildcards_and_escape_char() {
        assert_eq!(escape_like_pattern("plain"), "plain");
        assert_eq!(escape_like_pattern(r"100%_a\b"), r"100\%\_a\\b");
        assert_eq!(escape_like_pattern("%the%"), r"\%the\%");
    }

    #[test]
    fn build_pool_options_disables_test_before_acquire_sets_lifetime_and_clamps_max() {
        let opts = build_pool_options(24);
        assert_eq!(opts.get_max_connections(), 24);
        assert_eq!(opts.get_min_connections(), POOL_MIN_CONNECTIONS);
        assert_eq!(opts.get_acquire_timeout(), POOL_ACQUIRE_TIMEOUT);
        assert_eq!(opts.get_idle_timeout(), Some(POOL_IDLE_TIMEOUT));
        assert_eq!(opts.get_max_lifetime(), Some(POOL_MAX_LIFETIME));
        assert!(!opts.get_test_before_acquire());

        assert_eq!(
            build_pool_options(0).get_max_connections(),
            MIN_DB_MAX_CONNECTIONS
        );
        assert_eq!(
            build_pool_options(3).get_max_connections(),
            MIN_DB_MAX_CONNECTIONS
        );
        assert_eq!(
            build_pool_options(99).get_max_connections(),
            MAX_DB_MAX_CONNECTIONS
        );
    }
}
