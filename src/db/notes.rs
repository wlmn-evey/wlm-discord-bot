use std::collections::HashMap;

use serde::Serialize;
use sqlx::PgPool;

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
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    author_id: u64,
    author_name: &str,
    content: &str,
) -> sqlx::Result<MemberNoteRow> {
    sqlx::query_as(
        r#"
        INSERT INTO member_notes (guild_id, user_id, author_id, author_name, content)
        VALUES ($1, $2, $3, $4, $5)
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
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<MemberNoteRow>> {
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);
    sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, author_id, author_name, content, created_at
        FROM member_notes
        WHERE guild_id = $1 AND user_id = $2
        ORDER BY created_at DESC, id DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
}

pub async fn count_notes(pool: &PgPool, guild_id: u64, user_id: u64) -> sqlx::Result<i64> {
    let (count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM member_notes WHERE guild_id = $1 AND user_id = $2")
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .fetch_one(pool)
            .await?;
    Ok(count)
}

/// Bulk-count private staff notes per member for a guild (avoids N+1 queries).
pub async fn get_user_note_counts(pool: &PgPool, guild_id: u64) -> sqlx::Result<HashMap<u64, i64>> {
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT user_id, COUNT(*)::bigint
        FROM member_notes
        WHERE guild_id = $1
        GROUP BY user_id
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(uid_raw, count)| {
            let uid = serde_snowflake::from_db_id(uid_raw)?.get();
            Some((uid, count))
        })
        .collect())
}

pub async fn get_note_by_id(
    pool: &PgPool,
    guild_id: u64,
    note_id: i64,
) -> sqlx::Result<Option<MemberNoteRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, author_id, author_name, content, created_at
        FROM member_notes
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(note_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn delete_note(
    pool: &PgPool,
    guild_id: u64,
    note_id: i64,
) -> sqlx::Result<Option<MemberNoteRow>> {
    sqlx::query_as(
        r#"
        DELETE FROM member_notes
        WHERE id = $1 AND guild_id = $2
        RETURNING id, guild_id, user_id, author_id, author_name, content, created_at
        "#,
    )
    .bind(note_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn delete_note_for_user(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    note_id: i64,
) -> sqlx::Result<Option<MemberNoteRow>> {
    sqlx::query_as(
        r#"
        DELETE FROM member_notes
        WHERE id = $1 AND guild_id = $2 AND user_id = $3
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
    pool: &PgPool,
    guild_id: u64,
    search: Option<&str>,
    limit: i64,
) -> sqlx::Result<Vec<MemberNoteRow>> {
    let raw = search.map(str::trim).filter(|s| !s.is_empty());
    let numeric_id = raw
        .map(|s| s.trim_start_matches('#').trim())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<i64>().ok());
    let q_escaped = raw.map(|s| {
        let stripped = s.strip_prefix('#').unwrap_or(s);
        crate::db::moderation::escape_like_pattern(stripped)
    });
    sqlx::query_as(
        r#"
        SELECT id, guild_id, user_id, author_id, author_name, content, created_at
        FROM member_notes
        WHERE guild_id = $1
          AND ($2::text IS NULL
               OR ($4::bigint IS NOT NULL AND id = $4)
               OR CAST(id AS TEXT) LIKE '%' || $2 || '%' ESCAPE '\'
               OR LOWER(content) LIKE '%' || LOWER($2) || '%' ESCAPE '\'
               OR LOWER(author_name) LIKE '%' || LOWER($2) || '%' ESCAPE '\')
        ORDER BY CASE WHEN $4::bigint IS NOT NULL AND id = $4 THEN 0 ELSE 1 END,
                 created_at DESC, id DESC
        LIMIT $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(q_escaped.as_deref())
    .bind(limit.clamp(1, 50))
    .bind(numeric_id)
    .fetch_all(pool)
    .await
}
