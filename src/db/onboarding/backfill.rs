use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::{OnboardingError, OnboardingResult};

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OnboardingBackfillJobRow {
    pub id: String,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub job_type: String,
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub role_id: i64,
    pub cutoff_before: Option<String>,
    pub total_targets: i32,
    pub processed: i32,
    pub succeeded: i32,
    pub skipped: i32,
    pub failed: i32,
    pub status: String,
    pub created_by: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub last_error: Option<String>,
}

pub struct NewBackfillJob<'a> {
    pub id: &'a str,
    pub guild_id: u64,
    pub job_type: &'a str,
    pub role_id: u64,
    pub cutoff_before: Option<&'a str>,
    pub total_targets: i32,
    pub created_by: Option<&'a str>,
}

/// Insert a new `'running'` onboarding backfill job. Fails with `OnboardingError::Conflict`
/// if another backfill job is already running for this guild (enforced by partial unique index).
pub async fn create_job(
    pool: &PgPool,
    job: &NewBackfillJob<'_>,
) -> OnboardingResult<OnboardingBackfillJobRow> {
    let res: Result<OnboardingBackfillJobRow, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO onboarding_backfill_jobs (
            id,
            guild_id,
            job_type,
            role_id,
            cutoff_before,
            total_targets,
            processed,
            succeeded,
            skipped,
            failed,
            status,
            created_by,
            started_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, 0, 0, 0, 0, 'running', $7, utc_now_iso())
        RETURNING
            id,
            guild_id,
            job_type,
            role_id,
            cutoff_before,
            total_targets,
            processed,
            succeeded,
            skipped,
            failed,
            status,
            created_by,
            started_at,
            finished_at,
            last_error
        "#,
    )
    .bind(job.id)
    .bind(job.guild_id as i64)
    .bind(job.job_type)
    .bind(job.role_id as i64)
    .bind(job.cutoff_before)
    .bind(job.total_targets.max(0))
    .bind(job.created_by)
    .fetch_one(pool)
    .await;

    match res {
        Ok(row) => Ok(row),
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => Err(
            OnboardingError::Conflict(
                "A member role backfill job is already running for this server. Wait for it to finish or cancel it first."
                    .to_string(),
            ),
        ),
        Err(err) => Err(OnboardingError::Database(err.to_string())),
    }
}

pub async fn get_job(
    pool: &PgPool,
    guild_id: u64,
    job_id: &str,
) -> OnboardingResult<Option<OnboardingBackfillJobRow>> {
    let row: Option<OnboardingBackfillJobRow> = sqlx::query_as(
        r#"
        SELECT
            id,
            guild_id,
            job_type,
            role_id,
            cutoff_before,
            total_targets,
            processed,
            succeeded,
            skipped,
            failed,
            status,
            created_by,
            started_at,
            finished_at,
            last_error
        FROM onboarding_backfill_jobs
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(job_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn get_active_job_for_guild(
    pool: &PgPool,
    guild_id: u64,
) -> OnboardingResult<Option<OnboardingBackfillJobRow>> {
    let row: Option<OnboardingBackfillJobRow> = sqlx::query_as(
        r#"
        SELECT
            id,
            guild_id,
            job_type,
            role_id,
            cutoff_before,
            total_targets,
            processed,
            succeeded,
            skipped,
            failed,
            status,
            created_by,
            started_at,
            finished_at,
            last_error
        FROM onboarding_backfill_jobs
        WHERE guild_id = $1 AND status = 'running'
        ORDER BY started_at DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn update_job_progress(
    pool: &PgPool,
    job_id: &str,
    processed: i32,
    succeeded: i32,
    skipped: i32,
    failed: i32,
    last_error: Option<&str>,
) -> OnboardingResult<()> {
    sqlx::query(
        r#"
        UPDATE onboarding_backfill_jobs
        SET processed = $2,
            succeeded = $3,
            skipped = $4,
            failed = $5,
            last_error = COALESCE($6, last_error)
        WHERE id = $1 AND status = 'running'
        "#,
    )
    .bind(job_id)
    .bind(processed.max(0))
    .bind(succeeded.max(0))
    .bind(skipped.max(0))
    .bind(failed.max(0))
    .bind(last_error)
    .execute(pool)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn finish_job(
    pool: &PgPool,
    job_id: &str,
    status: &str,
    processed: i32,
    succeeded: i32,
    skipped: i32,
    failed: i32,
    last_error: Option<&str>,
) -> OnboardingResult<Option<OnboardingBackfillJobRow>> {
    let normalized = match status {
        "completed" | "cancelled" | "failed" => status,
        _ => "failed",
    };
    let row: Option<OnboardingBackfillJobRow> = sqlx::query_as(
        r#"
        UPDATE onboarding_backfill_jobs
        SET status = $2,
            processed = $3,
            succeeded = $4,
            skipped = $5,
            failed = $6,
            last_error = COALESCE($7, last_error),
            finished_at = COALESCE(finished_at, utc_now_iso())
        WHERE id = $1
        RETURNING
            id,
            guild_id,
            job_type,
            role_id,
            cutoff_before,
            total_targets,
            processed,
            succeeded,
            skipped,
            failed,
            status,
            created_by,
            started_at,
            finished_at,
            last_error
        "#,
    )
    .bind(job_id)
    .bind(normalized)
    .bind(processed.max(0))
    .bind(succeeded.max(0))
    .bind(skipped.max(0))
    .bind(failed.max(0))
    .bind(last_error)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Mark a running job as cancelled in PostgreSQL (safe to call even if the background worker
/// already exited or is mid-batch).
pub async fn cancel_job(
    pool: &PgPool,
    guild_id: u64,
    job_id: &str,
) -> OnboardingResult<Option<OnboardingBackfillJobRow>> {
    let row: Option<OnboardingBackfillJobRow> = sqlx::query_as(
        r#"
        UPDATE onboarding_backfill_jobs
        SET status = 'cancelled',
            finished_at = COALESCE(finished_at, utc_now_iso())
        WHERE guild_id = $1 AND id = $2 AND status = 'running'
        RETURNING
            id,
            guild_id,
            job_type,
            role_id,
            cutoff_before,
            total_targets,
            processed,
            succeeded,
            skipped,
            failed,
            status,
            created_by,
            started_at,
            finished_at,
            last_error
        "#,
    )
    .bind(guild_id as i64)
    .bind(job_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Bulk upsert `users.is_approved = TRUE` for a list of grandfathered guild member IDs
/// in a single PostgreSQL statement (0 Discord REST calls).
pub async fn bulk_mark_users_approved(
    pool: &PgPool,
    guild_id: u64,
    user_ids: &[u64],
) -> sqlx::Result<u64> {
    if user_ids.is_empty() {
        return Ok(0);
    }
    let ids_i64: Vec<i64> = user_ids.iter().map(|&id| id as i64).collect();
    let res = sqlx::query(
        r#"
        INSERT INTO users (guild_id, user_id, is_approved)
        SELECT $1, uid, TRUE
        FROM UNNEST($2::bigint[]) AS uid
        ON CONFLICT (guild_id, user_id) DO UPDATE SET
            is_approved = TRUE
        "#,
    )
    .bind(guild_id as i64)
    .bind(&ids_i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
