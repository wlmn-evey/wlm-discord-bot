use serde::Serialize;
use sqlx::SqlitePool;

use crate::serde_snowflake;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct MemberNoteRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub author_name: String,
    pub content: String,
    pub created_at: String,
}

pub async fn add_note(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
    author_id: u64,
    author_name: &str,
    content: &str,
) -> sqlx::Result<MemberNoteRow> {
    sqlx::query_as(
        r#"
        INSERT INTO member_notes (guild_id, user_id, author_id, author_name, content)
        VALUES (?, ?, ?, ?, ?)
        RETURNING id, guild_id, user_id, author_id, author_name, content, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(author_id as i64)
    .bind(author_name)
    .bind(content.trim())
    .fetch_one(pool)
    .await
}

pub async fn list_notes(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<MemberNoteRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, author_id, author_name, content, created_at
        FROM member_notes
        WHERE guild_id = ? AND user_id = ?
        ORDER BY created_at DESC, id DESC
        LIMIT ? OFFSET ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
}

pub async fn count_notes(pool: &SqlitePool, guild_id: u64, user_id: u64) -> sqlx::Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM member_notes WHERE guild_id = ? AND user_id = ?")
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .fetch_one(pool)
            .await?;
    Ok(count)
}

pub async fn get_note_by_id(
    pool: &SqlitePool,
    guild_id: u64,
    note_id: i64,
) -> sqlx::Result<Option<MemberNoteRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, author_id, author_name, content, created_at
        FROM member_notes
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(note_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn delete_note(
    pool: &SqlitePool,
    guild_id: u64,
    note_id: i64,
) -> sqlx::Result<Option<MemberNoteRow>> {
    sqlx::query_as(
        r#"
        DELETE FROM member_notes
        WHERE id = ? AND guild_id = ?
        RETURNING id, guild_id, user_id, author_id, author_name, content, created_at
        "#,
    )
    .bind(note_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn delete_note_for_user(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
    note_id: i64,
) -> sqlx::Result<Option<MemberNoteRow>> {
    sqlx::query_as(
        r#"
        DELETE FROM member_notes
        WHERE id = ? AND guild_id = ? AND user_id = ?
        RETURNING id, guild_id, user_id, author_id, author_name, content, created_at
        "#,
    )
    .bind(note_id)
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await
}

/// List recent staff notes across a guild for `/delnote` autocomplete.
pub async fn list_recent_guild_notes(
    pool: &SqlitePool,
    guild_id: u64,
    search: Option<&str>,
    limit: i64,
) -> sqlx::Result<Vec<MemberNoteRow>> {
    let q = search.map(str::trim).filter(|s| !s.is_empty());
    sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, author_id, author_name, content, created_at
        FROM member_notes
        WHERE guild_id = ?
          AND (? IS NULL
               OR CAST(id AS TEXT) LIKE '%' || ? || '%'
               OR LOWER(content) LIKE '%' || LOWER(?) || '%'
               OR LOWER(author_name) LIKE '%' || LOWER(?) || '%')
        ORDER BY created_at DESC, id DESC
        LIMIT ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(q)
    .bind(q)
    .bind(q)
    .bind(q)
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await
}
