use serde::Serialize;
use sqlx::SqlitePool;

use crate::serde_snowflake;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SamChannelReport {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub channel_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub channel_name: String,
    pub category_name: String,
    pub has_topic: bool,
    pub has_pinned_messages: bool,
    pub naming_convention_ok: bool,
    pub permissions_ok: bool,
    pub last_message_at: Option<String>,
    pub message_count_14d: i64,
    pub is_underutilized: bool,
    pub moderation_actions_14d: i64,
    pub health_score: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct UpsertSamReport {
    pub channel_id: u64,
    pub guild_id: u64,
    pub channel_name: String,
    pub category_name: String,
    pub has_topic: bool,
    pub has_pinned_messages: bool,
    pub naming_convention_ok: bool,
    pub permissions_ok: bool,
    pub last_message_at: Option<String>,
    pub message_count_14d: i64,
    pub is_underutilized: bool,
    pub moderation_actions_14d: i64,
    pub health_score: i64,
    pub updated_at: String,
}

pub async fn upsert_report(pool: &SqlitePool, report: &UpsertSamReport) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO sam_reports (
            channel_id, guild_id, channel_name, category_name,
            has_topic, has_pinned_messages, naming_convention_ok, permissions_ok,
            last_message_at, message_count_14d, is_underutilized,
            moderation_actions_14d, health_score, updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(channel_id) DO UPDATE SET
            guild_id = excluded.guild_id,
            channel_name = excluded.channel_name,
            category_name = excluded.category_name,
            has_topic = excluded.has_topic,
            has_pinned_messages = excluded.has_pinned_messages,
            naming_convention_ok = excluded.naming_convention_ok,
            permissions_ok = excluded.permissions_ok,
            last_message_at = excluded.last_message_at,
            message_count_14d = excluded.message_count_14d,
            is_underutilized = excluded.is_underutilized,
            moderation_actions_14d = excluded.moderation_actions_14d,
            health_score = excluded.health_score,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(report.channel_id as i64)
    .bind(report.guild_id as i64)
    .bind(&report.channel_name)
    .bind(&report.category_name)
    .bind(report.has_topic)
    .bind(report.has_pinned_messages)
    .bind(report.naming_convention_ok)
    .bind(report.permissions_ok)
    .bind(&report.last_message_at)
    .bind(report.message_count_14d)
    .bind(report.is_underutilized)
    .bind(report.moderation_actions_14d)
    .bind(report.health_score)
    .bind(&report.updated_at)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn list_reports(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<Vec<SamChannelReport>> {
    sqlx::query_as(
        r#"
        SELECT
            channel_id,
            guild_id,
            channel_name,
            category_name,
            CAST(has_topic AS BOOLEAN) AS has_topic,
            CAST(has_pinned_messages AS BOOLEAN) AS has_pinned_messages,
            CAST(naming_convention_ok AS BOOLEAN) AS naming_convention_ok,
            CAST(permissions_ok AS BOOLEAN) AS permissions_ok,
            last_message_at,
            message_count_14d,
            CAST(is_underutilized AS BOOLEAN) AS is_underutilized,
            moderation_actions_14d,
            health_score,
            updated_at
        FROM sam_reports
        WHERE guild_id = ?
        ORDER BY health_score ASC, channel_name ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

pub async fn delete_stale_channels(
    pool: &SqlitePool,
    guild_id: u64,
    active_channel_ids: &[u64],
) -> sqlx::Result<()> {
    if active_channel_ids.is_empty() {
        return Ok(());
    }
    let existing = list_reports(pool, guild_id).await?;
    for row in existing {
        if !active_channel_ids.contains(&(row.channel_id as u64)) {
            sqlx::query("DELETE FROM sam_reports WHERE channel_id = ?")
                .bind(row.channel_id)
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}
