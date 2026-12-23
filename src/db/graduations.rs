use std::collections::HashSet;

use sqlx::PgPool;

use crate::serde_snowflake::from_db_id;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QueuedGraduation {
    pub guild_id: i64,
    pub user_id: i64,
    pub requested_by: Option<i64>,
    pub added_at: String,
}

/// Add a user to a guild's fallback graduation queue. Returns `true` if newly inserted.
pub async fn enqueue_graduation(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    requested_by: Option<u64>,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        r#"
        INSERT INTO graduation_queue (guild_id, user_id, requested_by)
        VALUES ($1, $2, $3)
        ON CONFLICT (guild_id, user_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(requested_by.map(|id| id as i64))
    .execute(pool)
    .await?;

    Ok(result.rows_affected() > 0)
}

/// List all pending graduations for a guild without deleting them.
pub async fn list_pending_graduations(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<QueuedGraduation>> {
    sqlx::query_as(
        "SELECT guild_id, user_id, requested_by, added_at FROM graduation_queue WHERE guild_id = $1 ORDER BY added_at ASC, user_id ASC",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

/// Everyone whose graduation is already on its way. Nobody has to see to them anymore, so they don't
/// count as ready.
pub async fn people_on_their_way(pool: &PgPool, guild_id: u64) -> sqlx::Result<HashSet<u64>> {
    let rows = list_pending_graduations(pool, guild_id).await?;
    let ids = rows.into_iter().filter_map(|row| from_db_id(row.user_id));
    Ok(ids.map(|id| id.get()).collect())
}

/// Remove a single user row from a guild's graduation queue once processed.
/// Returns `true` if a row was actually removed.
pub async fn remove_from_queue(pool: &PgPool, guild_id: u64, user_id: i64) -> sqlx::Result<bool> {
    let res = sqlx::query("DELETE FROM graduation_queue WHERE guild_id = $1 AND user_id = $2")
        .bind(guild_id as i64)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
