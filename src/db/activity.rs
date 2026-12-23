use std::collections::HashMap;

use sqlx::PgPool;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ActivityRow {
    pub user_id: i64,
    pub message_count: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ActivitySnapshotRow {
    pub user_id: i64,
    pub message_count: i64,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ActivitySnapshot {
    pub message_count: i64,
    pub updated_at: Option<String>,
}

/// Atomically increment a user's message count in a guild and return the new count.
pub async fn increment_message_count(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO activity (guild_id, user_id, message_count, updated_at)
        VALUES ($1, $2, 1, utc_now_iso())
        ON CONFLICT(guild_id, user_id) DO UPDATE SET
            message_count = activity.message_count + 1,
            updated_at = utc_now_iso()
        RETURNING message_count
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Get a user's message count in a guild (0 if they have no recorded activity).
pub async fn get_message_count(pool: &PgPool, guild_id: u64, user_id: u64) -> sqlx::Result<i64> {
    let row: Option<(i64,)> =
        sqlx::query_as("SELECT message_count FROM activity WHERE guild_id = $1 AND user_id = $2")
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .fetch_optional(pool)
            .await?;

    Ok(row.map(|(c,)| c).unwrap_or(0))
}

/// Fetch message counts for all tracked users in a guild as a map (avoids N+1 queries).
pub async fn get_all_message_counts(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<HashMap<u64, i64>> {
    let rows: Vec<ActivityRow> =
        sqlx::query_as("SELECT user_id, message_count FROM activity WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_all(pool)
            .await?;

    Ok(rows
        .into_iter()
        .map(|r| (r.user_id as u64, r.message_count))
        .collect())
}

/// Fetch the message counts of these users. Anyone without messages is left out.
pub async fn get_message_counts(
    pool: &PgPool,
    guild_id: u64,
    user_ids: impl IntoIterator<Item = &u64>,
) -> sqlx::Result<HashMap<u64, i64>> {
    let user_ids: Vec<i64> = user_ids.into_iter().map(|&id| id as i64).collect();
    let rows: Vec<ActivityRow> = sqlx::query_as(
        "SELECT user_id, message_count FROM activity WHERE guild_id = $1 AND user_id = ANY($2)",
    )
    .bind(guild_id as i64)
    .bind(user_ids)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| (r.user_id as u64, r.message_count))
        .collect())
}

/// Fetch message counts and last-active timestamps for all tracked users in a guild.
pub async fn get_all_activity_snapshots(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<HashMap<u64, ActivitySnapshot>> {
    let rows: Vec<ActivitySnapshotRow> = sqlx::query_as(
        "SELECT user_id, message_count, updated_at FROM activity WHERE guild_id = $1",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.user_id as u64,
                ActivitySnapshot {
                    message_count: r.message_count,
                    updated_at: r.updated_at,
                },
            )
        })
        .collect())
}
