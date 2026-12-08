use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::PgPool;

/// Reserved `guild_id` in `scheduled_job_runs` for platform-wide / org-wide jobs (e.g. Givebutter sync).
pub const GLOBAL_JOB_GUILD_ID: u64 = 0;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ScheduledJobRunRow {
    pub guild_id: i64,
    pub job_name: String,
    pub last_run_at: String,
}

/// List recorded scheduled job runs relevant to a specific guild (including global jobs at `guild_id = 0`).
pub async fn list_guild_runs(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<ScheduledJobRunRow>> {
    sqlx::query_as(
        r#"
        SELECT guild_id, job_name, last_run_at
        FROM scheduled_job_runs
        WHERE guild_id = $1 OR guild_id = 0
        ORDER BY guild_id DESC, job_name ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

/// List all recorded scheduled job runs across all guilds.
pub async fn list_all_runs(pool: &PgPool) -> sqlx::Result<Vec<ScheduledJobRunRow>> {
    sqlx::query_as(
        "SELECT guild_id, job_name, last_run_at FROM scheduled_job_runs ORDER BY guild_id ASC, job_name ASC",
    )
    .fetch_all(pool)
    .await
}

/// Fetch the UTC timestamp when a scheduled background job last ran for `guild_id` (or `GLOBAL_JOB_GUILD_ID`).
pub async fn get_last_run(
    pool: &PgPool,
    guild_id: u64,
    job_name: &str,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT last_run_at FROM scheduled_job_runs WHERE guild_id = $1 AND job_name = $2",
    )
    .bind(guild_id as i64)
    .bind(job_name)
    .fetch_optional(pool)
    .await?;

    Ok(row.and_then(|(ts,)| {
        DateTime::parse_from_rfc3339(&ts)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    }))
}

/// Record that a scheduled background job ran at `Utc::now()` for `guild_id`.
pub async fn record_run(pool: &PgPool, guild_id: u64, job_name: &str) -> sqlx::Result<()> {
    let now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    sqlx::query(
        r#"
        INSERT INTO scheduled_job_runs (guild_id, job_name, last_run_at)
        VALUES ($1, $2, $3)
        ON CONFLICT(guild_id, job_name) DO UPDATE SET last_run_at = EXCLUDED.last_run_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(job_name)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns `true` if `(guild_id, job_name)` has never run or its last run is older than `interval`.
pub async fn is_due(
    pool: &PgPool,
    guild_id: u64,
    job_name: &str,
    interval: Duration,
) -> sqlx::Result<bool> {
    let Some(last_run) = get_last_run(pool, guild_id, job_name).await? else {
        return Ok(true);
    };
    Ok(Utc::now().signed_duration_since(last_run) >= interval)
}

/// Atomically claim a scheduled job if `(guild_id, job_name)` has never run or its `last_run_at`
/// is older than or equal to `Utc::now() - interval` (`PERF-11`).
///
/// Uses a single atomic `INSERT ... ON CONFLICT DO UPDATE ... WHERE last_run_at <= $cutoff
/// RETURNING guild_id` statement so overlapping rolling-deploy containers or concurrent manual +
/// scheduled ticks never execute the same due job twice.
pub async fn try_claim_due_job(
    pool: &PgPool,
    guild_id: u64,
    job_name: &str,
    interval: Duration,
) -> sqlx::Result<bool> {
    let now = Utc::now();
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let cutoff_iso = (now - interval).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let claimed: Option<(i64,)> = sqlx::query_as(
        r#"
        INSERT INTO scheduled_job_runs (guild_id, job_name, last_run_at)
        VALUES ($1, $2, $3)
        ON CONFLICT (guild_id, job_name) DO UPDATE
          SET last_run_at = EXCLUDED.last_run_at
          WHERE scheduled_job_runs.last_run_at <= $4
        RETURNING guild_id
        "#,
    )
    .bind(guild_id as i64)
    .bind(job_name)
    .bind(&now_iso)
    .bind(&cutoff_iso)
    .fetch_optional(pool)
    .await?;
    Ok(claimed.is_some())
}

/// Roll back a recently claimed job watermark to `Utc::now() - interval` so a transiently failed
/// scheduled run can be retried on the next scheduler tick instead of waiting a full interval.
pub async fn release_claim_for_retry(
    pool: &PgPool,
    guild_id: u64,
    job_name: &str,
    interval: Duration,
) -> sqlx::Result<()> {
    let retry_iso = (Utc::now() - interval)
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query(
        r#"
        UPDATE scheduled_job_runs
        SET last_run_at = $3
        WHERE guild_id = $1 AND job_name = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(job_name)
    .bind(&retry_iso)
    .execute(pool)
    .await?;
    Ok(())
}
