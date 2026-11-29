use serde::Serialize;
use sqlx::SqlitePool;

use crate::serde_snowflake;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ModerationLogRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub action: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub target_user_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub moderator_id: i64,
    pub reason: String,
    pub created_at: String,
}

pub async fn record_action(
    pool: &SqlitePool,
    guild_id: u64,
    action: &str,
    target_user_id: Option<u64>,
    channel_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO moderation_logs (guild_id, action, target_user_id, channel_id, moderator_id, reason)
        VALUES (?, ?, ?, ?, ?, ?)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(action)
    .bind(target_user_id.map(|id| id as i64))
    .bind(channel_id.map(|id| id as i64))
    .bind(moderator_id as i64)
    .bind(reason)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

pub async fn list_recent_actions(
    pool: &SqlitePool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<ModerationLogRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason, created_at
        FROM moderation_logs
        WHERE guild_id = ?
        ORDER BY created_at DESC, id DESC
        LIMIT ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(limit)
    .fetch_all(pool)
    .await
}
