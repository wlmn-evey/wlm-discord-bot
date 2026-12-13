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
    #[serde(default)]
    #[sqlx(default)]
    pub pending_approvals: i64,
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
    insert_job(pool, job).await
}

async fn insert_job(
    executor: impl sqlx::PgExecutor<'_>,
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
    .fetch_one(executor)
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
            last_error,
            (SELECT COUNT(*) FROM onboarding_backfill_targets t
             WHERE t.job_id = onboarding_backfill_jobs.id AND t.role_confirmed) AS pending_approvals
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
            last_error,
            (SELECT COUNT(*) FROM onboarding_backfill_targets t
             WHERE t.job_id = onboarding_backfill_jobs.id AND t.role_confirmed) AS pending_approvals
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
        WHERE id = $1 AND status = 'running'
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
    let mut tx = pool.begin().await?;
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
    .fetch_optional(&mut *tx)
    .await?;
    if row.is_some() {
        // Keep in-flight work to reconcile any grant Discord already accepted.
        sqlx::query("DELETE FROM onboarding_backfill_targets WHERE guild_id=$1 AND job_id=$2 AND claim_token IS NULL")
            .bind(guild_id as i64).bind(job_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(row)
}

/// Bulk upsert `users.is_approved = TRUE` for a list of grandfathered guild member IDs
/// in a single PostgreSQL statement (0 Discord REST calls).
pub async fn bulk_mark_users_approved(
    executor: impl sqlx::PgExecutor<'_>,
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
    .execute(executor)
    .await?;
    Ok(res.rows_affected())
}

/// Commit the database portion of a handoff as one unit, after any Discord
/// actions have been recorded. An error leaves both mode and cutoff unchanged.
pub async fn commit_handoff(
    pool: &PgPool,
    guild_id: u64,
    cutoff: Option<(&str, &str, &[u64])>,
    disable_rehearsal: bool,
    complete_setup: bool,
) -> sqlx::Result<u64> {
    let mut tx = pool.begin().await?;
    let mut count = 0;
    if let Some((before, policy, ids)) = cutoff {
        crate::db::settings::set_approval_grandfather_cutoff_in_tx(
            &mut tx,
            guild_id,
            Some(before),
            Some(policy),
        )
        .await?;
        count = bulk_mark_users_approved(&mut *tx, guild_id, ids).await?;
    }
    if disable_rehearsal {
        crate::db::settings::set_rehearsal_mode_in_tx(&mut tx, guild_id, false).await?;
    }
    if complete_setup {
        crate::db::guilds::mark_setup_completed(&mut *tx, guild_id).await?;
    }
    tx.commit().await?;
    Ok(count)
}

/// Publish the cutoff, job and exact membership snapshot together. No Discord
/// request is made until the targets have committed.
pub async fn enqueue_backfill(
    pool: &PgPool,
    job: &NewBackfillJob<'_>,
    policy: &str,
    targets: &[u64],
    exclude_unapproved: bool,
    unapproved_role: Option<u64>,
) -> OnboardingResult<OnboardingBackfillJobRow> {
    if job.total_targets as usize != targets.len() {
        return Err(OnboardingError::Validation(
            "Backfill target count changed.".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    let row = insert_job(&mut *tx, job).await?;
    crate::db::settings::set_approval_grandfather_cutoff_in_tx(
        &mut tx,
        job.guild_id,
        job.cutoff_before,
        Some(policy),
    )
    .await?;
    let ids: Vec<_> = targets.iter().map(|&id| id as i64).collect();
    sqlx::query(
        "INSERT INTO onboarding_backfill_targets (job_id, guild_id, user_id, exclude_unapproved, unapproved_role_id)
         SELECT $1, $2, uid, $4, $5 FROM UNNEST($3::bigint[]) AS uid"
    ).bind(job.id).bind(job.guild_id as i64).bind(ids).bind(exclude_unapproved)
        .bind(unapproved_role.map(|id| id as i64)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(row)
}

#[derive(Debug, sqlx::FromRow)]
pub struct BackfillTarget {
    pub job_id: String,
    pub guild_id: i64,
    pub role_id: i64,
    pub user_id: i64,
    pub claim_token: String,
    pub attempts: i32,
    pub role_confirmed: bool,
    pub exclude_unapproved: bool,
    pub unapproved_role_id: Option<i64>,
    pub cutoff_before: Option<String>,
    pub cancelled: bool,
}

/// Keep Discord calls outside transactions. A new token fences off a late
/// completion by an expired worker. Expired claims are checked against Discord
/// before any further grant.
pub async fn claim_target(pool: &PgPool) -> sqlx::Result<Option<BackfillTarget>> {
    let token = format!("{:032x}", rand::random::<u128>());
    sqlx::query_as(
        r#"
        WITH candidate AS (
            SELECT t.job_id, t.user_id, j.role_id, j.cutoff_before, j.status
            FROM onboarding_backfill_targets t
            JOIN onboarding_backfill_jobs j ON j.id=t.job_id AND j.guild_id=t.guild_id
            WHERE (j.status='running' OR (j.status='cancelled' AND t.claim_token IS NOT NULL))
              AND (t.lease_until IS NULL OR t.lease_until <= NOW())
            ORDER BY t.role_confirmed DESC, t.lease_until ASC NULLS LAST, j.started_at, t.user_id
            LIMIT 1 FOR UPDATE OF t SKIP LOCKED
        )
        UPDATE onboarding_backfill_targets t
        SET lease_until=NOW()+INTERVAL '60 seconds', claim_token=$1, attempts=attempts+1
        FROM candidate c WHERE t.job_id=c.job_id AND t.user_id=c.user_id
        RETURNING t.job_id,t.guild_id,c.role_id,t.user_id,t.claim_token,t.attempts,t.role_confirmed,
                  t.exclude_unapproved,t.unapproved_role_id,c.cutoff_before,c.status='cancelled' AS cancelled
        "#,
    ).bind(token).fetch_optional(pool).await
}

pub async fn can_dispatch(pool: &PgPool, target: &BackfillTarget) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM onboarding_backfill_targets t JOIN onboarding_backfill_jobs j
         ON t.job_id=j.id WHERE t.job_id=$1 AND t.user_id=$2 AND t.claim_token=$3 AND
         t.lease_until>NOW() AND NOT t.role_confirmed AND j.status='running')",
    )
    .bind(&target.job_id)
    .bind(target.user_id)
    .bind(&target.claim_token)
    .fetch_one(pool)
    .await
}

#[derive(Debug)]
pub enum GrantOutcome {
    Granted,
    Skipped,
    Failed(&'static str),
}

/// Checkpoint the Discord result first. Then retire the target, approve the
/// member and increment the job counters in a single transaction. If either
/// write fails the target survives and can be reconciled on the next lease.
pub async fn record_target(
    pool: &PgPool,
    target: &BackfillTarget,
    outcome: GrantOutcome,
) -> sqlx::Result<Option<OnboardingBackfillJobRow>> {
    let (success, skip, fail, reason) = match outcome {
        GrantOutcome::Granted => (1, 0, 0, None),
        GrantOutcome::Skipped => (0, 1, 0, None),
        GrantOutcome::Failed(reason) => (0, 0, 1, Some(reason)),
    };
    if success == 1 && !target.role_confirmed {
        sqlx::query("UPDATE onboarding_backfill_targets SET role_confirmed=TRUE WHERE job_id=$1 AND user_id=$2 AND claim_token=$3")
            .bind(&target.job_id).bind(target.user_id).bind(&target.claim_token).execute(pool).await?;
    }
    let mut tx = pool.begin().await?;
    // Use the same job -> target order as cancellation.
    sqlx::query("SELECT id FROM onboarding_backfill_jobs WHERE id=$1 FOR UPDATE")
        .bind(&target.job_id)
        .fetch_one(&mut *tx)
        .await?;
    let owned = sqlx::query(
        "DELETE FROM onboarding_backfill_targets WHERE job_id=$1 AND user_id=$2 AND claim_token=$3",
    )
    .bind(&target.job_id)
    .bind(target.user_id)
    .bind(&target.claim_token)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if owned == 0 {
        return Ok(None);
    }
    if success == 1 {
        bulk_mark_users_approved(&mut *tx, target.guild_id as u64, &[target.user_id as u64])
            .await?;
    }
    sqlx::query(
        "UPDATE onboarding_backfill_jobs SET processed=processed+1, succeeded=succeeded+$2,
         skipped=skipped+$3, failed=failed+$4, last_error=COALESCE($5,last_error)
         WHERE id=$1",
    )
    .bind(&target.job_id)
    .bind(success)
    .bind(skip)
    .bind(fail)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    let final_row = finalize_empty_job(&mut tx, Some(&target.job_id)).await?;
    tx.commit().await?;
    Ok(final_row)
}

// Also handle a zero-target launch, or erasure removing the final queued ID.
// Do not overwrite cancellation, even if an in-flight Discord grant completes.
async fn finalize_empty_job(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    job_id: Option<&str>,
) -> sqlx::Result<Option<OnboardingBackfillJobRow>> {
    sqlx::query_as(
        "UPDATE onboarding_backfill_jobs SET
         status=CASE WHEN failed>0 THEN 'failed' ELSE 'completed' END,
         skipped=skipped+GREATEST(0,total_targets-processed), processed=total_targets,
         finished_at=utc_now_iso()
         WHERE status='running' AND id=(
            SELECT j.id FROM onboarding_backfill_jobs j
            WHERE j.status='running' AND ($1::text IS NULL OR j.id=$1)
            AND NOT EXISTS (SELECT 1 FROM onboarding_backfill_targets t WHERE t.job_id=j.id)
            ORDER BY j.started_at LIMIT 1 FOR UPDATE OF j SKIP LOCKED
         ) RETURNING *",
    )
    .bind(job_id)
    .fetch_optional(&mut **tx)
    .await
}

pub async fn finish_empty_job(pool: &PgPool) -> sqlx::Result<Option<OnboardingBackfillJobRow>> {
    let mut tx = pool.begin().await?;
    let row = finalize_empty_job(&mut tx, None).await?;
    tx.commit().await?;
    Ok(row)
}
