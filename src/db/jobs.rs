use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::SqlitePool;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ScheduledJobRunRow {
    pub job_name: String,
    pub last_run_at: String,
}

/// List all recorded scheduled job runs ordered by job name.
pub async fn list_all_runs(pool: &SqlitePool) -> sqlx::Result<Vec<ScheduledJobRunRow>> {
    sqlx::query_as("SELECT job_name, last_run_at FROM scheduled_job_runs ORDER BY job_name ASC")
        .fetch_all(pool)
        .await
}

/// Fetch the UTC timestamp when a scheduled background job last ran.
pub async fn get_last_run(
    pool: &SqlitePool,
    job_name: &str,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT last_run_at FROM scheduled_job_runs WHERE job_name = ?")
            .bind(job_name)
            .fetch_optional(pool)
            .await?;

    Ok(row.and_then(|(ts,)| {
        DateTime::parse_from_rfc3339(&ts)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    }))
}

/// Record that a scheduled background job ran at `Utc::now()`.
pub async fn record_run(pool: &SqlitePool, job_name: &str) -> sqlx::Result<()> {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO scheduled_job_runs (job_name, last_run_at)
        VALUES (?, ?)
        ON CONFLICT(job_name) DO UPDATE SET last_run_at = excluded.last_run_at
        "#,
    )
    .bind(job_name)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns `true` if `job_name` has never run or its last run is older than `interval`.
pub async fn is_due(pool: &SqlitePool, job_name: &str, interval: Duration) -> sqlx::Result<bool> {
    let Some(last_run) = get_last_run(pool, job_name).await? else {
        return Ok(true);
    };
    Ok(Utc::now().signed_duration_since(last_run) >= interval)
}
