use std::collections::HashSet;
use std::fmt::Write as _;

use chrono::{Duration, Utc};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use super::{
    BODY_MAX_LEN, BODY_MIN_LEN, MAX_TAGS_PER_QUESTION, MOD_REASON_MAX_LEN, QaError,
    QaPendingCounts, QaQuestionRow, QaResult, SEARCH_QUERY_MAX_LEN, TITLE_MAX_LEN, TITLE_MIN_LEN,
    settings,
};

/// Deterministic 16-hex-char content revision fingerprint for optimistic concurrency checks (`QA-01`).
/// Changes whenever `title`, `body`, or `updated_at` changes — even for same-second edits.
pub fn question_revision_token(title: &str, body: &str, updated_at: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(updated_at.as_bytes());
    hasher.update(b"\x1f");
    hasher.update(title.as_bytes());
    hasher.update(b"\x1f");
    hasher.update(body.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct QuestionFilter<'a> {
    pub status: Option<&'a str>,
    pub category_id: Option<i64>,
    pub tag_id: Option<i64>,
    pub author_id: Option<u64>,
    /// When `true`, restrict results to `status IN ('approved', 'closed')` even if `status` is `None`.
    pub approved_or_closed_only: bool,
    /// When `true`, restrict results to categories with `qa_categories.enabled = TRUE` (`QA-15`).
    pub enabled_categories_only: bool,
    pub limit: i64,
    pub offset: i64,
}

macro_rules! question_select_sql {
    ($suffix:literal) => {
        concat!(
            "SELECT q.id, q.guild_id, q.category_id, c.name AS category_name, ",
            "q.author_id, q.show_author_name, ",
            "q.title, q.body, q.status, q.vote_score, q.answer_count, q.view_count, ",
            "q.accepted_answer_id, q.escalation_level, q.moderated_by, q.moderated_at, ",
            "q.moderation_reason, q.closed_at, q.closed_by, q.close_reason, ",
            "q.internal_close_note, q.mod_alert_channel_id, q.mod_alert_message_id, ",
            "q.forum_channel_id, q.forum_thread_id, q.forum_starter_message_id, ",
            "q.created_at, q.updated_at ",
            "FROM qa_questions q INNER JOIN qa_categories c ON c.id = q.category_id ",
            $suffix
        )
    };
}

pub fn validate_title_and_body(title: &str, body: &str) -> QaResult<(String, String)> {
    let clean_title = title.trim();
    let title_len = clean_title.chars().count();
    if !(TITLE_MIN_LEN..=TITLE_MAX_LEN).contains(&title_len) {
        return Err(QaError::Validation(format!(
            "Question title must be between {TITLE_MIN_LEN} and {TITLE_MAX_LEN} characters."
        )));
    }
    let clean_body = body.trim();
    let body_len = clean_body.chars().count();
    if !(BODY_MIN_LEN..=BODY_MAX_LEN).contains(&body_len) {
        return Err(QaError::Validation(format!(
            "Question details must be between {BODY_MIN_LEN} and {BODY_MAX_LEN} characters."
        )));
    }
    Ok((clean_title.to_string(), clean_body.to_string()))
}

#[allow(clippy::too_many_arguments)]
pub async fn ask_question(
    pool: &PgPool,
    guild_id: u64,
    author_id: u64,
    category_id: i64,
    title: &str,
    body: &str,
    tag_ids: &[i64],
    show_author_name: bool,
) -> QaResult<QaQuestionRow> {
    let (clean_title, clean_body) = validate_title_and_body(title, body)?;

    let mut unique_tags = Vec::new();
    let mut seen = HashSet::new();
    for &tid in tag_ids {
        if seen.insert(tid) {
            unique_tags.push(tid);
        }
    }
    if unique_tags.len() > MAX_TAGS_PER_QUESTION {
        return Err(QaError::Validation(format!(
            "You can choose at most {MAX_TAGS_PER_QUESTION} tags."
        )));
    }

    let cfg = settings::get_settings(pool, guild_id).await?;
    if !cfg.enabled {
        return Err(QaError::Forbidden(
            "The Q&A system is currently disabled.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;

    if !super::write_allowed(&mut tx, guild_id, author_id, "qa_participation").await? {
        return Err(QaError::Forbidden(
            "Q&A participation is paused.".to_string(),
        ));
    }

    // Serialize daily quota checks per (feature, guild, author) (`QA-08`).
    let lock_key = format!("qa_q:{guild_id}:{author_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0::bigint))")
        .bind(&lock_key)
        .execute(&mut *tx)
        .await?;

    let cat_enabled: Option<(bool,)> =
        sqlx::query_as("SELECT enabled FROM qa_categories WHERE id = $1 AND guild_id = $2")
            .bind(category_id)
            .bind(guild_id as i64)
            .fetch_optional(&mut *tx)
            .await?;
    match cat_enabled {
        None => {
            return Err(QaError::Validation(
                "That category does not exist.".to_string(),
            ));
        }
        Some((false,)) => {
            return Err(QaError::Validation(
                "That category is currently disabled. Please choose another.".to_string(),
            ));
        }
        Some((true,)) => {}
    }

    for &tid in &unique_tags {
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

    let since_24h = (Utc::now() - Duration::hours(24))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let (asked_today,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions
        WHERE guild_id = $1
          AND author_id = $2
          AND created_at >= $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .bind(&since_24h)
    .fetch_one(&mut *tx)
    .await?;

    if asked_today >= cfg.questions_per_day {
        return Err(QaError::RateLimited(format!(
            "You've reached the limit of {} questions in 24 hours. Please try again later.",
            cfg.questions_per_day
        )));
    }

    let (question_id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO qa_questions (
            guild_id, category_id, author_id, show_author_name, title, body, status
        )
        VALUES ($1, $2, $3, $4, $5, $6, 'pending')
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .bind(author_id as i64)
    .bind(show_author_name)
    .bind(&clean_title)
    .bind(&clean_body)
    .fetch_one(&mut *tx)
    .await?;

    for tid in &unique_tags {
        sqlx::query("INSERT INTO qa_question_tags (question_id, tag_id) VALUES ($1, $2)")
            .bind(question_id)
            .bind(tid)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;

    get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found after creation.".to_string()))
}

pub async fn get_question(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<Option<QaQuestionRow>> {
    let row: Option<QaQuestionRow> =
        sqlx::query_as(question_select_sql!("WHERE q.guild_id = $1 AND q.id = $2"))
            .bind(guild_id as i64)
            .bind(question_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

pub async fn get_question_by_forum_thread(
    pool: &PgPool,
    guild_id: u64,
    forum_thread_id: u64,
) -> QaResult<Option<QaQuestionRow>> {
    let row: Option<QaQuestionRow> = sqlx::query_as(question_select_sql!(
        "WHERE q.guild_id = $1 AND q.forum_thread_id = $2"
    ))
    .bind(guild_id as i64)
    .bind(forum_thread_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_forum_linked_questions(
    pool: &PgPool,
    guild_id: u64,
    only_approved: bool,
    limit: i64,
    offset: i64,
) -> QaResult<Vec<QaQuestionRow>> {
    list_forum_linked_questions_windowed(pool, guild_id, only_approved, None, limit, offset).await
}

/// List Forum-linked Q&A questions with an optional recency window for closed threads (`PERF-10`)
/// so startup/resume reconciliation sweeps do not scan unbounded historical archived threads.
pub async fn list_forum_linked_questions_windowed(
    pool: &PgPool,
    guild_id: u64,
    only_approved: bool,
    closed_since_iso: Option<&str>,
    limit: i64,
    offset: i64,
) -> QaResult<Vec<QaQuestionRow>> {
    let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
        "WHERE q.guild_id = $1 \
         AND q.forum_thread_id IS NOT NULL \
         AND ( \
             q.status = 'approved' \
             OR ( \
                 NOT $2 \
                 AND q.status = 'closed' \
                 AND ($3::text IS NULL OR COALESCE(q.closed_at, q.updated_at, q.created_at) >= $3) \
             ) \
         ) \
         ORDER BY q.created_at DESC, q.id DESC \
         LIMIT $4 OFFSET $5"
    ))
    .bind(guild_id as i64)
    .bind(only_approved)
    .bind(closed_since_iso)
    .bind(limit.clamp(1, 200))
    .bind(offset.max(0))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Only increment `view_count` for `approved` questions.
pub async fn increment_view_count_if_approved(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<bool> {
    let res = sqlx::query(
        r#"
        UPDATE qa_questions
        SET view_count = view_count + 1
        WHERE guild_id = $1 AND id = $2 AND status = 'approved'
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn list_questions(
    pool: &PgPool,
    guild_id: u64,
    filter: &QuestionFilter<'_>,
) -> QaResult<(Vec<QaQuestionRow>, i64)> {
    let limit = filter.limit.clamp(1, 100);
    let offset = filter.offset.max(0);
    let status = filter.status.map(str::trim).filter(|s| !s.is_empty());

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id
        WHERE q.guild_id = $1
          AND ($2::text IS NULL OR q.status = $2)
          AND (NOT $3 OR q.status IN ('approved', 'closed'))
          AND ($4::bigint IS NULL OR q.category_id = $4)
          AND ($5::bigint IS NULL OR q.author_id = $5)
          AND ($6::bigint IS NULL OR EXISTS (
              SELECT 1 FROM qa_question_tags qt
              WHERE qt.question_id = q.id AND qt.tag_id = $6
          ))
          AND (NOT $7 OR c.enabled = TRUE)
        "#,
    )
    .bind(guild_id as i64)
    .bind(status)
    .bind(filter.approved_or_closed_only)
    .bind(filter.category_id)
    .bind(filter.author_id.map(|id| id as i64))
    .bind(filter.tag_id)
    .bind(filter.enabled_categories_only)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
        "WHERE q.guild_id = $1 \
         AND ($2::text IS NULL OR q.status = $2) \
         AND (NOT $3 OR q.status IN ('approved', 'closed')) \
         AND ($4::bigint IS NULL OR q.category_id = $4) \
         AND ($5::bigint IS NULL OR q.author_id = $5) \
         AND ($6::bigint IS NULL OR EXISTS ( \
             SELECT 1 FROM qa_question_tags qt \
             WHERE qt.question_id = q.id AND qt.tag_id = $6 \
         )) \
         AND (NOT $7 OR c.enabled = TRUE) \
         ORDER BY q.created_at DESC, q.id DESC \
         LIMIT $8 OFFSET $9"
    ))
    .bind(guild_id as i64)
    .bind(status)
    .bind(filter.approved_or_closed_only)
    .bind(filter.category_id)
    .bind(filter.author_id.map(|id| id as i64))
    .bind(filter.tag_id)
    .bind(filter.enabled_categories_only)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Full-text search backed by PostgreSQL GIN `to_tsvector('english', ...)` + `plainto_tsquery`
/// (with escaped `ILIKE` fallback for punctuation/stopword-only queries).
pub async fn search_questions(
    pool: &PgPool,
    guild_id: u64,
    query: &str,
    status_filter: Option<&str>,
    category_id: Option<i64>,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaQuestionRow>, i64)> {
    search_questions_filtered(
        pool,
        guild_id,
        query,
        status_filter,
        category_id,
        None,
        false,
        limit,
        offset,
    )
    .await
}

/// Full-text search supporting optional `tag_id` and `approved_or_closed_only` visibility enforcement.
#[allow(clippy::too_many_arguments)]
pub async fn search_questions_filtered(
    pool: &PgPool,
    guild_id: u64,
    query: &str,
    status_filter: Option<&str>,
    category_id: Option<i64>,
    tag_id: Option<i64>,
    approved_or_closed_only: bool,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaQuestionRow>, i64)> {
    let trimmed = query.trim();
    let len = trimmed.chars().count();
    if len == 0 {
        return Err(QaError::Validation(
            "Please enter a search query.".to_string(),
        ));
    }
    if len > SEARCH_QUERY_MAX_LEN {
        return Err(QaError::Validation(format!(
            "Search query must be at most {SEARCH_QUERY_MAX_LEN} characters."
        )));
    }

    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);
    let status = status_filter.map(str::trim).filter(|s| !s.is_empty());

    // Check whether plainto_tsquery yields any non-empty lexemes; otherwise fall back to escaped ILIKE.
    let (has_tsquery,): (bool,) =
        sqlx::query_as("SELECT plainto_tsquery('english', $1)::text <> ''")
            .bind(trimmed)
            .fetch_one(pool)
            .await?;

    if has_tsquery {
        let (total,): (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*)
            FROM qa_questions q
            WHERE q.guild_id = $1
              AND to_tsvector('english', q.title || ' ' || q.body) @@ plainto_tsquery('english', $2)
              AND ($3::text IS NULL OR q.status = $3)
              AND (NOT $4 OR q.status IN ('approved', 'closed'))
              AND ($5::bigint IS NULL OR q.category_id = $5)
              AND ($6::bigint IS NULL OR EXISTS (
                  SELECT 1 FROM qa_question_tags qt
                  WHERE qt.question_id = q.id AND qt.tag_id = $6
              ))
            "#,
        )
        .bind(guild_id as i64)
        .bind(trimmed)
        .bind(status)
        .bind(approved_or_closed_only)
        .bind(category_id)
        .bind(tag_id)
        .fetch_one(pool)
        .await?;

        let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
            "WHERE q.guild_id = $1 \
             AND to_tsvector('english', q.title || ' ' || q.body) @@ plainto_tsquery('english', $2) \
             AND ($3::text IS NULL OR q.status = $3) \
             AND (NOT $4 OR q.status IN ('approved', 'closed')) \
             AND ($5::bigint IS NULL OR q.category_id = $5) \
             AND ($6::bigint IS NULL OR EXISTS ( \
                 SELECT 1 FROM qa_question_tags qt \
                 WHERE qt.question_id = q.id AND qt.tag_id = $6 \
             )) \
             ORDER BY ts_rank(to_tsvector('english', q.title || ' ' || q.body), plainto_tsquery('english', $2)) DESC, \
                      q.vote_score DESC, q.created_at DESC \
             LIMIT $7 OFFSET $8"
        ))
        .bind(guild_id as i64)
        .bind(trimmed)
        .bind(status)
        .bind(approved_or_closed_only)
        .bind(category_id)
        .bind(tag_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;

        return Ok((rows, total));
    }

    let pattern = format!("%{}%", crate::db::escape_like_pattern(trimmed));
    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions q
        WHERE q.guild_id = $1
          AND (q.title ILIKE $2 ESCAPE '\' OR q.body ILIKE $2 ESCAPE '\')
          AND ($3::text IS NULL OR q.status = $3)
          AND (NOT $4 OR q.status IN ('approved', 'closed'))
          AND ($5::bigint IS NULL OR q.category_id = $5)
          AND ($6::bigint IS NULL OR EXISTS (
              SELECT 1 FROM qa_question_tags qt
              WHERE qt.question_id = q.id AND qt.tag_id = $6
          ))
        "#,
    )
    .bind(guild_id as i64)
    .bind(&pattern)
    .bind(status)
    .bind(approved_or_closed_only)
    .bind(category_id)
    .bind(tag_id)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
        "WHERE q.guild_id = $1 \
         AND (q.title ILIKE $2 ESCAPE '\\' OR q.body ILIKE $2 ESCAPE '\\') \
         AND ($3::text IS NULL OR q.status = $3) \
         AND (NOT $4 OR q.status IN ('approved', 'closed')) \
         AND ($5::bigint IS NULL OR q.category_id = $5) \
         AND ($6::bigint IS NULL OR EXISTS ( \
             SELECT 1 FROM qa_question_tags qt \
             WHERE qt.question_id = q.id AND qt.tag_id = $6 \
         )) \
         ORDER BY q.vote_score DESC, q.created_at DESC \
         LIMIT $7 OFFSET $8"
    ))
    .bind(guild_id as i64)
    .bind(&pattern)
    .bind(status)
    .bind(approved_or_closed_only)
    .bind(category_id)
    .bind(tag_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Author edits their own question. Editing an `approved` or `rejected` question returns it to
/// `pending` moderation review. Enforces `cfg.enabled`, transactional status check, and atomic tag update.
pub async fn edit_question(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    actor_id: u64,
    new_title: &str,
    new_body: &str,
    new_tag_ids: Option<&[i64]>,
) -> QaResult<(QaQuestionRow, bool)> {
    let (clean_title, clean_body) = validate_title_and_body(new_title, new_body)?;

    let cfg = settings::get_settings(pool, guild_id).await?;
    if !cfg.enabled {
        return Err(QaError::Forbidden(
            "The Q&A system is currently disabled.".to_string(),
        ));
    }

    let unique_tags: Option<Vec<i64>> = if let Some(tags) = new_tag_ids {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for &id in tags {
            if seen.insert(id) {
                unique.push(id);
            }
        }
        if unique.len() > MAX_TAGS_PER_QUESTION {
            return Err(QaError::Validation(format!(
                "A question can have at most {MAX_TAGS_PER_QUESTION} tags."
            )));
        }
        Some(unique)
    } else {
        None
    };

    let mut tx = pool.begin().await?;

    let (existing_author_id, existing_status): (i64, String) = sqlx::query_as(
        "SELECT author_id, status FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if existing_author_id != actor_id as i64 {
        return Err(QaError::Forbidden(
            "Only the question author can edit this question.".to_string(),
        ));
    }
    if existing_status == "closed" {
        return Err(QaError::Conflict(
            "Closed questions cannot be edited.".to_string(),
        ));
    }

    if let Some(ref tags) = unique_tags {
        for &tid in tags {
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
    }

    let returned_to_pending = existing_status != "pending";

    let updated_res = sqlx::query(
        r#"
        UPDATE qa_questions
        SET title = $1,
            body = $2,
            status = 'pending',
            moderated_by = NULL,
            moderated_at = NULL,
            moderation_reason = NULL,
            updated_at = utc_now_iso()
        WHERE id = $3 AND guild_id = $4 AND status != 'closed'
        "#,
    )
    .bind(&clean_title)
    .bind(&clean_body)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    if updated_res.rows_affected() == 0 {
        return Err(QaError::Conflict(
            "Closed questions cannot be edited.".to_string(),
        ));
    }

    if let Some(ref tags) = unique_tags {
        sqlx::query("DELETE FROM qa_question_tags WHERE question_id = $1")
            .bind(question_id)
            .execute(&mut *tx)
            .await?;
        for &tid in tags {
            sqlx::query("INSERT INTO qa_question_tags (question_id, tag_id) VALUES ($1, $2)")
                .bind(question_id)
                .bind(tid)
                .execute(&mut *tx)
                .await?;
        }
    }

    tx.commit().await?;

    let updated = get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found after edit.".to_string()))?;

    Ok((updated, returned_to_pending))
}

/// Toggle whether the author's display name is shown publicly on their question.
pub async fn set_question_attribution(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    actor_id: u64,
    show_author_name: bool,
) -> QaResult<QaQuestionRow> {
    let existing = get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if existing.author_id != actor_id as i64 {
        return Err(QaError::Forbidden(
            "Only the question author can change name visibility.".to_string(),
        ));
    }

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET show_author_name = $1,
            updated_at = utc_now_iso()
        WHERE id = $2 AND guild_id = $3
        "#,
    )
    .bind(show_author_name)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))
}

/// Moderator approves or rejects a question. Enforces self-review prevention.
pub async fn moderate_question(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    moderator_id: u64,
    new_status: &str,
    reason: Option<&str>,
) -> QaResult<QaQuestionRow> {
    moderate_question_checked(
        pool,
        guild_id,
        question_id,
        moderator_id,
        new_status,
        reason,
        None,
        None,
    )
    .await
}

/// Moderator approves or rejects a question with optional optimistic revision/timestamp guards
/// (`QA-01`) so pending bait-and-switch edits return `QaError::Conflict` (`409 Conflict`).
#[allow(clippy::too_many_arguments)]
pub async fn moderate_question_checked(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    moderator_id: u64,
    new_status: &str,
    reason: Option<&str>,
    expected_updated_at: Option<&str>,
    expected_revision: Option<&str>,
) -> QaResult<QaQuestionRow> {
    if new_status != "approved" && new_status != "rejected" {
        return Err(QaError::Validation(
            "Moderation status must be `approved` or `rejected`.".to_string(),
        ));
    }

    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(r) = &clean_reason
        && r.chars().count() > MOD_REASON_MAX_LEN
    {
        return Err(QaError::Validation(format!(
            "Moderation reason must be at most {MOD_REASON_MAX_LEN} characters."
        )));
    }

    let mut tx = pool.begin().await?;

    let (existing_author_id, existing_status, existing_title, existing_body, existing_updated_at): (
        i64,
        String,
        String,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT author_id, status, title, body, updated_at FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if existing_author_id == moderator_id as i64 {
        return Err(QaError::Forbidden(
            "You cannot moderate your own question. Another staff member must review it."
                .to_string(),
        ));
    }
    if existing_status == "closed" {
        return Err(QaError::Conflict(
            "This question is closed and cannot be approved or rejected.".to_string(),
        ));
    }

    if let Some(exp_rev) = expected_revision.map(str::trim).filter(|s| !s.is_empty()) {
        let actual_rev =
            question_revision_token(&existing_title, &existing_body, &existing_updated_at);
        if exp_rev != actual_rev {
            return Err(QaError::Conflict(
                "This question was edited after the review card was rendered. Please review the updated content before approving."
                    .to_string(),
            ));
        }
    }
    if let Some(exp_ts) = expected_updated_at.map(str::trim).filter(|s| !s.is_empty())
        && exp_ts != existing_updated_at
    {
        return Err(QaError::Conflict(
            "This question was edited after you loaded it. Please refresh and review the updated content before approving."
                .to_string(),
        ));
    }

    let res = sqlx::query(
        r#"
        UPDATE qa_questions
        SET status = $1,
            moderated_by = $2,
            moderated_at = utc_now_iso(),
            moderation_reason = $3,
            updated_at = utc_now_iso()
        WHERE id = $4 AND guild_id = $5 AND status != 'closed'
        "#,
    )
    .bind(new_status)
    .bind(moderator_id as i64)
    .bind(&clean_reason)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    if res.rows_affected() == 0 {
        return Err(QaError::Conflict(
            "This question is closed and cannot be approved or rejected.".to_string(),
        ));
    }

    tx.commit().await?;

    get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))
}

/// Moderator closes a question with a required public close reason and an optional internal staff note.
pub async fn close_question(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    moderator_id: u64,
    close_reason: &str,
    internal_note: Option<&str>,
) -> QaResult<QaQuestionRow> {
    let clean_reason = close_reason.trim();
    if clean_reason.is_empty() || clean_reason.chars().count() > MOD_REASON_MAX_LEN {
        return Err(QaError::Validation(format!(
            "Close reason must be between 1 and {MOD_REASON_MAX_LEN} characters."
        )));
    }
    let clean_internal = internal_note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(note) = &clean_internal
        && note.chars().count() > MOD_REASON_MAX_LEN
    {
        return Err(QaError::Validation(format!(
            "Internal note must be at most {MOD_REASON_MAX_LEN} characters."
        )));
    }

    let mut tx = pool.begin().await?;

    let (existing_status,): (String,) = sqlx::query_as(
        "SELECT status FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if existing_status == "closed" {
        return Err(QaError::Conflict(
            "This question is already closed.".to_string(),
        ));
    }

    let res = sqlx::query(
        r#"
        UPDATE qa_questions
        SET status = 'closed',
            closed_at = utc_now_iso(),
            closed_by = $1,
            close_reason = $2,
            internal_close_note = $3,
            updated_at = utc_now_iso()
        WHERE id = $4 AND guild_id = $5 AND status != 'closed'
        "#,
    )
    .bind(moderator_id as i64)
    .bind(clean_reason)
    .bind(&clean_internal)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    if res.rows_affected() == 0 {
        return Err(QaError::Conflict(
            "This question is already closed.".to_string(),
        ));
    }

    tx.commit().await?;

    get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))
}

pub async fn set_question_mod_alert_message(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    channel_id: u64,
    message_id: u64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_questions
        SET mod_alert_channel_id = $1, mod_alert_message_id = $2
        WHERE id = $3 AND guild_id = $4
        "#,
    )
    .bind(channel_id as i64)
    .bind(message_id as i64)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_question_forum_post(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    forum_channel_id: u64,
    forum_thread_id: u64,
    forum_starter_message_id: u64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_questions
        SET forum_channel_id = $1,
            forum_thread_id = $2,
            forum_starter_message_id = $3
        WHERE id = $4 AND guild_id = $5
        "#,
    )
    .bind(forum_channel_id as i64)
    .bind(forum_thread_id as i64)
    .bind(forum_starter_message_id as i64)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_question_forum_post(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_questions
        SET forum_channel_id = NULL,
            forum_thread_id = NULL,
            forum_starter_message_id = NULL,
            updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn count_pending_items(pool: &PgPool, guild_id: u64) -> QaResult<QaPendingCounts> {
    let (pending_questions,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM qa_questions WHERE guild_id = $1 AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    let (pending_answers,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM qa_answers WHERE guild_id = $1 AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(QaPendingCounts {
        pending_questions,
        pending_answers,
        total_pending: pending_questions + pending_answers,
    })
}

pub async fn count_approved_questions(pool: &PgPool, guild_id: u64) -> QaResult<i64> {
    let (count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id AND c.guild_id = q.guild_id
        WHERE q.guild_id = $1
          AND q.status = 'approved'
          AND c.enabled = TRUE
        "#,
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PublicQuestionSort {
    #[default]
    Recent,
    Votes,
    Unanswered,
}

impl PublicQuestionSort {
    pub fn parse(raw: Option<&str>) -> QaResult<Self> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("recent") | Some("newest") => Ok(Self::Recent),
            Some("votes") | Some("top") => Ok(Self::Votes),
            Some("unanswered") => Ok(Self::Unanswered),
            Some(_) => Err(QaError::Validation(
                "Invalid sort parameter. Expected `recent`, `votes`, or `unanswered`.".to_string(),
            )),
        }
    }
}

/// Public browse endpoint query: strictly returns **`status = 'approved'`** questions only.
pub async fn list_public_questions(
    pool: &PgPool,
    guild_id: u64,
    category_id: Option<i64>,
    tag_id: Option<i64>,
    sort: PublicQuestionSort,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaQuestionRow>, i64)> {
    let limit = limit.clamp(1, 50);
    let offset = offset.max(0);
    let unanswered_only = sort == PublicQuestionSort::Unanswered;

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id
        WHERE q.guild_id = $1
          AND q.status = 'approved'
          AND c.enabled = TRUE
          AND ($2::bigint IS NULL OR q.category_id = $2)
          AND ($3::bigint IS NULL OR EXISTS (
              SELECT 1 FROM qa_question_tags qt
              WHERE qt.question_id = q.id AND qt.tag_id = $3
          ))
          AND (NOT $4 OR (q.answer_count = 0 AND q.accepted_answer_id IS NULL))
        "#,
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .bind(tag_id)
    .bind(unanswered_only)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaQuestionRow> = match sort {
        PublicQuestionSort::Votes => {
            sqlx::query_as(question_select_sql!(
                "WHERE q.guild_id = $1 \
                 AND q.status = 'approved' \
                 AND c.enabled = TRUE \
                 AND ($2::bigint IS NULL OR q.category_id = $2) \
                 AND ($3::bigint IS NULL OR EXISTS ( \
                     SELECT 1 FROM qa_question_tags qt \
                     WHERE qt.question_id = q.id AND qt.tag_id = $3 \
                 )) \
                 ORDER BY q.vote_score DESC, q.created_at DESC, q.id DESC \
                 LIMIT $4 OFFSET $5"
            ))
            .bind(guild_id as i64)
            .bind(category_id)
            .bind(tag_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
        }
        PublicQuestionSort::Unanswered => {
            sqlx::query_as(question_select_sql!(
                "WHERE q.guild_id = $1 \
                 AND q.status = 'approved' \
                 AND c.enabled = TRUE \
                 AND q.answer_count = 0 \
                 AND q.accepted_answer_id IS NULL \
                 AND ($2::bigint IS NULL OR q.category_id = $2) \
                 AND ($3::bigint IS NULL OR EXISTS ( \
                     SELECT 1 FROM qa_question_tags qt \
                     WHERE qt.question_id = q.id AND qt.tag_id = $3 \
                 )) \
                 ORDER BY q.created_at DESC, q.id DESC \
                 LIMIT $4 OFFSET $5"
            ))
            .bind(guild_id as i64)
            .bind(category_id)
            .bind(tag_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
        }
        PublicQuestionSort::Recent => {
            sqlx::query_as(question_select_sql!(
                "WHERE q.guild_id = $1 \
                 AND q.status = 'approved' \
                 AND c.enabled = TRUE \
                 AND ($2::bigint IS NULL OR q.category_id = $2) \
                 AND ($3::bigint IS NULL OR EXISTS ( \
                     SELECT 1 FROM qa_question_tags qt \
                     WHERE qt.question_id = q.id AND qt.tag_id = $3 \
                 )) \
                 ORDER BY q.created_at DESC, q.id DESC \
                 LIMIT $4 OFFSET $5"
            ))
            .bind(guild_id as i64)
            .bind(category_id)
            .bind(tag_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
        }
    };

    Ok((rows, total))
}

/// Public full-text search: strictly returns **`status = 'approved'`** questions in enabled categories,
/// supporting optional category & tag filters.
pub async fn search_public_questions(
    pool: &PgPool,
    guild_id: u64,
    query: &str,
    category_id: Option<i64>,
    tag_id: Option<i64>,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaQuestionRow>, i64)> {
    let trimmed = query.trim();
    let len = trimmed.chars().count();
    if len == 0 {
        return Err(QaError::Validation(
            "Please enter a search query.".to_string(),
        ));
    }
    if len > SEARCH_QUERY_MAX_LEN {
        return Err(QaError::Validation(format!(
            "Search query must be at most {SEARCH_QUERY_MAX_LEN} characters."
        )));
    }

    let limit = limit.clamp(1, 50);
    let offset = offset.max(0);

    let (has_tsquery,): (bool,) =
        sqlx::query_as("SELECT plainto_tsquery('english', $1)::text <> ''")
            .bind(trimmed)
            .fetch_one(pool)
            .await?;

    if has_tsquery {
        let (total,): (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*)
            FROM qa_questions q
            INNER JOIN qa_categories c ON c.id = q.category_id
            WHERE q.guild_id = $1
              AND q.status = 'approved'
              AND c.enabled = TRUE
              AND to_tsvector('english', q.title || ' ' || q.body) @@ plainto_tsquery('english', $2)
              AND ($3::bigint IS NULL OR q.category_id = $3)
              AND ($4::bigint IS NULL OR EXISTS (
                  SELECT 1 FROM qa_question_tags qt
                  WHERE qt.question_id = q.id AND qt.tag_id = $4
              ))
            "#,
        )
        .bind(guild_id as i64)
        .bind(trimmed)
        .bind(category_id)
        .bind(tag_id)
        .fetch_one(pool)
        .await?;

        let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
            "WHERE q.guild_id = $1 \
             AND q.status = 'approved' \
             AND c.enabled = TRUE \
             AND to_tsvector('english', q.title || ' ' || q.body) @@ plainto_tsquery('english', $2) \
             AND ($3::bigint IS NULL OR q.category_id = $3) \
             AND ($4::bigint IS NULL OR EXISTS ( \
                 SELECT 1 FROM qa_question_tags qt \
                 WHERE qt.question_id = q.id AND qt.tag_id = $4 \
             )) \
             ORDER BY ts_rank(to_tsvector('english', q.title || ' ' || q.body), plainto_tsquery('english', $2)) DESC, \
                      q.vote_score DESC, q.created_at DESC \
             LIMIT $5 OFFSET $6"
        ))
        .bind(guild_id as i64)
        .bind(trimmed)
        .bind(category_id)
        .bind(tag_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;

        return Ok((rows, total));
    }

    let pattern = format!("%{}%", crate::db::escape_like_pattern(trimmed));
    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id
        WHERE q.guild_id = $1
          AND q.status = 'approved'
          AND c.enabled = TRUE
          AND (q.title ILIKE $2 ESCAPE '\' OR q.body ILIKE $2 ESCAPE '\')
          AND ($3::bigint IS NULL OR q.category_id = $3)
          AND ($4::bigint IS NULL OR EXISTS (
              SELECT 1 FROM qa_question_tags qt
              WHERE qt.question_id = q.id AND qt.tag_id = $4
          ))
        "#,
    )
    .bind(guild_id as i64)
    .bind(&pattern)
    .bind(category_id)
    .bind(tag_id)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
        "WHERE q.guild_id = $1 \
         AND q.status = 'approved' \
         AND c.enabled = TRUE \
         AND (q.title ILIKE $2 ESCAPE '\\' OR q.body ILIKE $2 ESCAPE '\\') \
         AND ($3::bigint IS NULL OR q.category_id = $3) \
         AND ($4::bigint IS NULL OR EXISTS ( \
             SELECT 1 FROM qa_question_tags qt \
             WHERE qt.question_id = q.id AND qt.tag_id = $4 \
         )) \
         ORDER BY q.vote_score DESC, q.created_at DESC \
         LIMIT $5 OFFSET $6"
    ))
    .bind(guild_id as i64)
    .bind(&pattern)
    .bind(category_id)
    .bind(tag_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}
