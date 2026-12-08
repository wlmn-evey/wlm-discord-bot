use std::collections::{HashMap, HashSet};

use sqlx::PgPool;

use super::{
    CATEGORY_DESC_MAX_LEN, CATEGORY_NAME_MAX_LEN, MAX_TAGS_PER_QUESTION, QaCategoryRow, QaError,
    QaResult, QaTagRow, TAG_NAME_MAX_LEN,
};

pub fn slugify(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    slug.trim_matches('-').to_string()
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db_err| db_err.code())
        .is_some_and(|code| code == "23505")
}

fn is_fk_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db_err| db_err.code())
        .is_some_and(|code| code == "23503")
}

pub async fn list_categories(
    pool: &PgPool,
    guild_id: u64,
    only_enabled: bool,
) -> QaResult<Vec<QaCategoryRow>> {
    let rows: Vec<QaCategoryRow> = sqlx::query_as(
        r#"
        SELECT
            c.id,
            c.guild_id,
            c.name,
            c.slug,
            c.description,
            c.display_order,
            c.enabled,
            c.forum_channel_id,
            c.created_by,
            (
                SELECT COUNT(*)
                FROM qa_questions q
                WHERE q.category_id = c.id AND q.guild_id = c.guild_id
            ) AS question_count,
            c.created_at,
            c.updated_at
        FROM qa_categories c
        WHERE c.guild_id = $1
          AND (NOT $2 OR c.enabled = TRUE)
        ORDER BY c.display_order ASC, c.id ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(only_enabled)
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

pub async fn get_category(
    pool: &PgPool,
    guild_id: u64,
    category_id: i64,
) -> QaResult<Option<QaCategoryRow>> {
    let row: Option<QaCategoryRow> = sqlx::query_as(
        r#"
        SELECT
            c.id,
            c.guild_id,
            c.name,
            c.slug,
            c.description,
            c.display_order,
            c.enabled,
            c.forum_channel_id,
            c.created_by,
            (
                SELECT COUNT(*)
                FROM qa_questions q
                WHERE q.category_id = c.id AND q.guild_id = c.guild_id
            ) AS question_count,
            c.created_at,
            c.updated_at
        FROM qa_categories c
        WHERE c.guild_id = $1 AND c.id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .fetch_optional(pool)
    .await?;

    Ok(row)
}

pub async fn create_category(
    pool: &PgPool,
    guild_id: u64,
    name: &str,
    description: Option<&str>,
    display_order: i64,
    forum_channel_id: Option<u64>,
    created_by: u64,
) -> QaResult<QaCategoryRow> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > CATEGORY_NAME_MAX_LEN {
        return Err(QaError::Validation(format!(
            "Category name must be between 1 and {CATEGORY_NAME_MAX_LEN} characters."
        )));
    }
    let slug = slugify(trimmed);
    if slug.is_empty() {
        return Err(QaError::Validation(
            "Category name must include at least one letter or number.".to_string(),
        ));
    }
    let desc = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(d) = &desc
        && d.chars().count() > CATEGORY_DESC_MAX_LEN
    {
        return Err(QaError::Validation(format!(
            "Category description must be at most {CATEGORY_DESC_MAX_LEN} characters."
        )));
    }

    let inserted: Result<(i64,), sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO qa_categories (guild_id, name, slug, description, display_order, forum_channel_id, created_by)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(trimmed)
    .bind(&slug)
    .bind(&desc)
    .bind(display_order)
    .bind(forum_channel_id.map(|id| id as i64))
    .bind(created_by as i64)
    .fetch_one(pool)
    .await;

    let id = match inserted {
        Ok((id,)) => id,
        Err(err) if is_unique_violation(&err) => {
            return Err(QaError::Conflict(format!(
                "A category with slug `{slug}` already exists."
            )));
        }
        Err(err) => return Err(err.into()),
    };

    get_category(pool, guild_id, id)
        .await?
        .ok_or_else(|| QaError::NotFound("Category not found after creation.".to_string()))
}

#[allow(clippy::too_many_arguments)]
pub async fn update_category(
    pool: &PgPool,
    guild_id: u64,
    category_id: i64,
    name: Option<&str>,
    description: Option<Option<&str>>,
    display_order: Option<i64>,
    enabled: Option<bool>,
    forum_channel_id: Option<Option<u64>>,
) -> QaResult<QaCategoryRow> {
    let mut tx = pool.begin().await?;

    let existing: (String, String, Option<String>, i64, bool, Option<i64>) = sqlx::query_as(
        r#"
        SELECT name, slug, description, display_order, enabled, forum_channel_id
        FROM qa_categories
        WHERE id = $1 AND guild_id = $2
        FOR UPDATE
        "#,
    )
    .bind(category_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Category not found.".to_string()))?;

    let (new_name, new_slug) = if let Some(raw_name) = name {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > CATEGORY_NAME_MAX_LEN {
            return Err(QaError::Validation(format!(
                "Category name must be between 1 and {CATEGORY_NAME_MAX_LEN} characters."
            )));
        }
        let slug = slugify(trimmed);
        if slug.is_empty() {
            return Err(QaError::Validation(
                "Category name must include at least one letter or number.".to_string(),
            ));
        }
        (trimmed.to_string(), slug)
    } else {
        (existing.0, existing.1)
    };

    let new_desc = match description {
        Some(Some(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > CATEGORY_DESC_MAX_LEN {
                return Err(QaError::Validation(format!(
                    "Category description must be at most {CATEGORY_DESC_MAX_LEN} characters."
                )));
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(None) => None,
        None => existing.2,
    };

    let new_order = display_order.unwrap_or(existing.3);
    let new_enabled = enabled.unwrap_or(existing.4);
    let new_forum_channel_id = match forum_channel_id {
        Some(opt) => opt.map(|id| id as i64),
        None => existing.5,
    };

    let res = sqlx::query(
        r#"
        UPDATE qa_categories
        SET name = $1,
            slug = $2,
            description = $3,
            display_order = $4,
            enabled = $5,
            forum_channel_id = $6,
            updated_at = utc_now_iso()
        WHERE id = $7 AND guild_id = $8
        "#,
    )
    .bind(&new_name)
    .bind(&new_slug)
    .bind(&new_desc)
    .bind(new_order)
    .bind(new_enabled)
    .bind(new_forum_channel_id)
    .bind(category_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await;

    if let Err(err) = res {
        if is_unique_violation(&err) {
            return Err(QaError::Conflict(format!(
                "Another category with slug `{new_slug}` already exists."
            )));
        }
        return Err(err.into());
    }

    tx.commit().await?;

    get_category(pool, guild_id, category_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Category not found.".to_string()))
}

/// FK-protected category deletion: issues DELETE unconditionally and translates PostgreSQL
/// `23503` foreign_key_violation into `QaError::Conflict`.
pub async fn delete_category(pool: &PgPool, guild_id: u64, category_id: i64) -> QaResult<()> {
    let res = sqlx::query("DELETE FROM qa_categories WHERE id = $1 AND guild_id = $2")
        .bind(category_id)
        .bind(guild_id as i64)
        .execute(pool)
        .await;

    match res {
        Ok(done) if done.rows_affected() == 0 => {
            Err(QaError::NotFound("Category not found.".to_string()))
        }
        Ok(_) => Ok(()),
        Err(err) if is_fk_violation(&err) => Err(QaError::Conflict(
            "Cannot delete a category that still has questions. Disable it or move those questions first."
                .to_string(),
        )),
        Err(err) => Err(err.into()),
    }
}

pub async fn list_tags(pool: &PgPool, guild_id: u64) -> QaResult<Vec<QaTagRow>> {
    let rows: Vec<QaTagRow> = sqlx::query_as(
        r#"
        SELECT
            t.id,
            t.guild_id,
            t.name,
            t.slug,
            (
                SELECT COUNT(*)
                FROM qa_question_tags qt
                WHERE qt.tag_id = t.id
            ) AS question_count,
            t.created_at
        FROM qa_tags t
        WHERE t.guild_id = $1
        ORDER BY LOWER(t.name) ASC, t.id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

pub async fn create_tag(pool: &PgPool, guild_id: u64, name: &str) -> QaResult<QaTagRow> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > TAG_NAME_MAX_LEN {
        return Err(QaError::Validation(format!(
            "Tag name must be between 1 and {TAG_NAME_MAX_LEN} characters."
        )));
    }
    let slug = slugify(trimmed);
    if slug.is_empty() {
        return Err(QaError::Validation(
            "Tag name must include at least one letter or number.".to_string(),
        ));
    }

    let res: Result<(i64, String), sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO qa_tags (guild_id, name, slug)
        VALUES ($1, $2, $3)
        RETURNING id, created_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(trimmed)
    .bind(&slug)
    .fetch_one(pool)
    .await;

    let (id, created_at) = match res {
        Ok(pair) => pair,
        Err(err) if is_unique_violation(&err) => {
            return Err(QaError::Conflict(format!(
                "A tag with slug `{slug}` already exists."
            )));
        }
        Err(err) => return Err(err.into()),
    };

    Ok(QaTagRow {
        id,
        guild_id: guild_id as i64,
        name: trimmed.to_string(),
        slug,
        question_count: 0,
        created_at,
    })
}

pub async fn delete_tag(pool: &PgPool, guild_id: u64, tag_id: i64) -> QaResult<()> {
    let done = sqlx::query("DELETE FROM qa_tags WHERE id = $1 AND guild_id = $2")
        .bind(tag_id)
        .bind(guild_id as i64)
        .execute(pool)
        .await?;

    if done.rows_affected() == 0 {
        return Err(QaError::NotFound("Tag not found.".to_string()));
    }
    Ok(())
}

/// Replace all tags on a question with a deduplicated set of up to `MAX_TAGS_PER_QUESTION` guild tags.
pub async fn set_question_tags(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    tag_ids: &[i64],
) -> QaResult<Vec<QaTagRow>> {
    let mut unique: Vec<i64> = Vec::new();
    let mut seen = HashSet::new();
    for &id in tag_ids {
        if seen.insert(id) {
            unique.push(id);
        }
    }
    if unique.len() > MAX_TAGS_PER_QUESTION {
        return Err(QaError::Validation(format!(
            "A question can have at most {MAX_TAGS_PER_QUESTION} tags."
        )));
    }

    let mut tx = pool.begin().await?;

    let exists: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE")
            .bind(question_id)
            .bind(guild_id as i64)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(QaError::NotFound("Question not found.".to_string()));
    }

    for &tid in &unique {
        let valid: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM qa_tags WHERE id = $1 AND guild_id = $2")
                .bind(tid)
                .bind(guild_id as i64)
                .fetch_optional(&mut *tx)
                .await?;
        if valid.is_none() {
            return Err(QaError::Validation(format!(
                "Tag #{tid} does not exist in this server."
            )));
        }
    }

    sqlx::query("DELETE FROM qa_question_tags WHERE question_id = $1")
        .bind(question_id)
        .execute(&mut *tx)
        .await?;

    for tid in &unique {
        sqlx::query("INSERT INTO qa_question_tags (question_id, tag_id) VALUES ($1, $2)")
            .bind(question_id)
            .bind(tid)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    list_tags_for_question(pool, guild_id, question_id).await
}

pub async fn list_tags_for_question(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<Vec<QaTagRow>> {
    let rows: Vec<QaTagRow> = sqlx::query_as(
        r#"
        SELECT
            t.id,
            t.guild_id,
            t.name,
            t.slug,
            0::bigint AS question_count,
            t.created_at
        FROM qa_tags t
        INNER JOIN qa_question_tags qt ON qt.tag_id = t.id
        WHERE qt.question_id = $1 AND t.guild_id = $2
        ORDER BY LOWER(t.name) ASC, t.id ASC
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

#[derive(sqlx::FromRow)]
struct QuestionTagJoinRow {
    question_id: i64,
    id: i64,
    guild_id: i64,
    name: String,
    slug: String,
    created_at: String,
}

pub async fn list_tags_for_questions(
    pool: &PgPool,
    guild_id: u64,
    question_ids: &[i64],
) -> QaResult<HashMap<i64, Vec<QaTagRow>>> {
    let mut map: HashMap<i64, Vec<QaTagRow>> = HashMap::new();
    if question_ids.is_empty() {
        return Ok(map);
    }

    let rows: Vec<QuestionTagJoinRow> = sqlx::query_as(
        r#"
        SELECT
            qt.question_id,
            t.id,
            t.guild_id,
            t.name,
            t.slug,
            t.created_at
        FROM qa_question_tags qt
        INNER JOIN qa_tags t ON t.id = qt.tag_id
        WHERE t.guild_id = $1
          AND qt.question_id = ANY($2)
        ORDER BY LOWER(t.name) ASC, t.id ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_ids)
    .fetch_all(pool)
    .await?;

    for r in rows {
        map.entry(r.question_id).or_default().push(QaTagRow {
            id: r.id,
            guild_id: r.guild_id,
            name: r.name,
            slug: r.slug,
            question_count: 0,
            created_at: r.created_at,
        });
    }

    Ok(map)
}

/// Enabled categories for unauthenticated/public API consumers, with **approved-only** question counts.
pub async fn list_public_categories(pool: &PgPool, guild_id: u64) -> QaResult<Vec<QaCategoryRow>> {
    let rows: Vec<QaCategoryRow> = sqlx::query_as(
        r#"
        SELECT
            c.id,
            c.guild_id,
            c.name,
            c.slug,
            c.description,
            c.display_order,
            c.enabled,
            c.forum_channel_id,
            c.created_by,
            (
                SELECT COUNT(*)
                FROM qa_questions q
                WHERE q.category_id = c.id
                  AND q.guild_id = c.guild_id
                  AND q.status = 'approved'
            ) AS question_count,
            c.created_at,
            c.updated_at
        FROM qa_categories c
        WHERE c.guild_id = $1 AND c.enabled = TRUE
        ORDER BY c.display_order ASC, c.id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

/// Guild tags for public API consumers, with **approved-only** question counts.
pub async fn list_public_tags(pool: &PgPool, guild_id: u64) -> QaResult<Vec<QaTagRow>> {
    let rows: Vec<QaTagRow> = sqlx::query_as(
        r#"
        SELECT
            t.id,
            t.guild_id,
            t.name,
            t.slug,
            (
                SELECT COUNT(*)
                FROM qa_question_tags qt
                INNER JOIN qa_questions q ON q.id = qt.question_id
                INNER JOIN qa_categories c ON c.id = q.category_id AND c.guild_id = q.guild_id
                WHERE qt.tag_id = t.id
                  AND q.guild_id = t.guild_id
                  AND q.status = 'approved'
                  AND c.enabled = TRUE
            ) AS question_count,
            t.created_at
        FROM qa_tags t
        WHERE t.guild_id = $1
        ORDER BY LOWER(t.name) ASC, t.id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

pub async fn resolve_category_by_slug(
    pool: &PgPool,
    guild_id: u64,
    slug: &str,
) -> QaResult<Option<i64>> {
    let clean = slug.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return Ok(None);
    }
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM qa_categories WHERE guild_id = $1 AND slug = $2 AND enabled = TRUE",
    )
    .bind(guild_id as i64)
    .bind(&clean)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id,)| id))
}

pub async fn resolve_tag_by_slug(
    pool: &PgPool,
    guild_id: u64,
    slug: &str,
) -> QaResult<Option<i64>> {
    let clean = slug.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return Ok(None);
    }
    let row: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM qa_tags WHERE guild_id = $1 AND slug = $2")
            .bind(guild_id as i64)
            .bind(&clean)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(id,)| id))
}
