use sqlx::SqlitePool;

/// Add a user to the fallback graduation queue. Returns `true` if newly inserted.
pub async fn enqueue_graduation(pool: &SqlitePool, user_id: u64) -> sqlx::Result<bool> {
    let result = sqlx::query(
        r#"
        INSERT OR IGNORE INTO graduation_queue (user_id)
        VALUES (?)
        "#,
    )
    .bind(user_id as i64)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() > 0)
}

/// Atomically drain and return all queued user IDs.
pub async fn drain_graduation_queue(pool: &SqlitePool) -> sqlx::Result<Vec<u64>> {
    let mut tx = pool.begin().await?;

    let rows: Vec<(i64,)> =
        sqlx::query_as("SELECT user_id FROM graduation_queue ORDER BY added_at")
            .fetch_all(&mut *tx)
            .await?;

    if !rows.is_empty() {
        sqlx::query("DELETE FROM graduation_queue")
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(rows.into_iter().map(|(id,)| id as u64).collect())
}
