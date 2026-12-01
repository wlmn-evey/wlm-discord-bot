use sqlx::PgPool;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QueuedGraduation {
    pub user_id: i64,
    pub requested_by: Option<i64>,
    pub added_at: String,
}

/// Add a user to the fallback graduation queue. Returns `true` if newly inserted.
pub async fn enqueue_graduation(
    pool: &PgPool,
    user_id: u64,
    requested_by: Option<u64>,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        r#"
        INSERT INTO graduation_queue (user_id, requested_by)
        VALUES ($1, $2)
        ON CONFLICT (user_id) DO NOTHING
        "#,
    )
    .bind(user_id as i64)
    .bind(requested_by.map(|id| id as i64))
    .execute(pool)
    .await?;

    Ok(result.rows_affected() > 0)
}

/// List all pending graduations without deleting them (call `remove_from_queue` only after Discord succeeds).
pub async fn list_pending_graduations(pool: &PgPool) -> sqlx::Result<Vec<QueuedGraduation>> {
    sqlx::query_as(
        "SELECT user_id, requested_by, added_at FROM graduation_queue ORDER BY added_at ASC, user_id ASC",
    )
    .fetch_all(pool)
    .await
}

/// Remove a single user row from the graduation queue once processed (accepts raw `i64` to clean invalid rows too).
/// Returns `true` if a row was actually removed.
pub async fn remove_from_queue(pool: &PgPool, user_id: i64) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM graduation_queue WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
