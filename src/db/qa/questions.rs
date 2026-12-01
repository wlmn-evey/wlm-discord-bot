use std::collections::HashSet;

use sqlx::SqlitePool;

use super::{
    BODY_MAX_LEN, BODY_MIN_LEN, MAX_TAGS_PER_QUESTION, MOD_REASON_MAX_LEN, QaError,
    QaPendingCounts, QaQuestionRow, QaResult, SEARCH_QUERY_MAX_LEN, TITLE_MAX_LEN, TITLE_MIN_LEN,
    settings,
};

#[derive(Debug, Clone, Default)]
pub struct QuestionFilter<'a> {
    pub status: Option<&'a str>,
    pub category_id: Option<i64>,
    pub tag_id: Option<i64>,
    pub author_id: Option<u64>,
    pub limit: i64,
    pub offset: i64,
}

macro_rules! question_select_sql {
    ($suffix:literal) => {
        concat!(
            "SELECT q.id, q.guild_id, q.category_id, c.name AS category_name, ",
            "q.author_id, CAST(q.show_author_name AS BOOLEAN) AS show_author_name, ",
            "q.title, q.body, q.status, q.vote_score, q.answer_count, q.view_count, ",
            "q.accepted_answer_id, q.escalation_level, q.moderated_by, q.moderated_at, ",
            "q.moderation_reason, q.closed_at, q.closed_by, q.close_reason, ",
            "q.internal_close_note, q.mod_alert_channel_id, q.mod_alert_message_id, ",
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
    pool: &SqlitePool,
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

    // Check category exists and is enabled for this guild.
    let cat_enabled: Option<(i64,)> =
        sqlx::query_as("SELECT enabled FROM qa_categories WHERE id = ? AND guild_id = ?")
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
        Some((0,)) => {
            return Err(QaError::Validation(
                "That category is currently disabled. Please choose another.".to_string(),
            ));
        }
        Some(_) => {}
    }

    // Validate tags belong to this guild.
    for &tid in &unique_tags {
        let valid: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM qa_tags WHERE id = ? AND guild_id = ?")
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

    // Enforce daily questions-per-user cap (trailing 24 hours).
    let (asked_today,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions
        WHERE guild_id = ?
          AND author_id = ?
          AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-24 hours')
        "#,
    )
    .bind(guild_id as i64)
    .bind(author_id as i64)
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
        VALUES (?, ?, ?, ?, ?, ?, 'pending')
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .bind(author_id as i64)
    .bind(if show_author_name { 1i64 } else { 0i64 })
    .bind(&clean_title)
    .bind(&clean_body)
    .fetch_one(&mut *tx)
    .await?;

    for tid in &unique_tags {
        sqlx::query("INSERT INTO qa_question_tags (question_id, tag_id) VALUES (?, ?)")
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
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<Option<QaQuestionRow>> {
    let row: Option<QaQuestionRow> =
        sqlx::query_as(question_select_sql!("WHERE q.guild_id = ? AND q.id = ?"))
            .bind(guild_id as i64)
            .bind(question_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

/// Only increment `view_count` for `approved` questions so probes on pending/rejected/non-existent
/// IDs never distort public view metrics.
pub async fn increment_view_count_if_approved(
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<bool> {
    let res = sqlx::query(
        r#"
        UPDATE qa_questions
        SET view_count = view_count + 1
        WHERE guild_id = ? AND id = ? AND status = 'approved'
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn list_questions(
    pool: &SqlitePool,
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
        WHERE q.guild_id = ?
          AND (? IS NULL OR q.status = ?)
          AND (? IS NULL OR q.category_id = ?)
          AND (? IS NULL OR q.author_id = ?)
          AND (? IS NULL OR EXISTS (
              SELECT 1 FROM qa_question_tags qt
              WHERE qt.question_id = q.id AND qt.tag_id = ?
          ))
        "#,
    )
    .bind(guild_id as i64)
    .bind(status)
    .bind(status)
    .bind(filter.category_id)
    .bind(filter.category_id)
    .bind(filter.author_id.map(|id| id as i64))
    .bind(filter.author_id.map(|id| id as i64))
    .bind(filter.tag_id)
    .bind(filter.tag_id)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
        "WHERE q.guild_id = ? \
         AND (? IS NULL OR q.status = ?) \
         AND (? IS NULL OR q.category_id = ?) \
         AND (? IS NULL OR q.author_id = ?) \
         AND (? IS NULL OR EXISTS ( \
             SELECT 1 FROM qa_question_tags qt \
             WHERE qt.question_id = q.id AND qt.tag_id = ? \
         )) \
         ORDER BY q.created_at DESC, q.id DESC \
         LIMIT ? OFFSET ?"
    ))
    .bind(guild_id as i64)
    .bind(status)
    .bind(status)
    .bind(filter.category_id)
    .bind(filter.category_id)
    .bind(filter.author_id.map(|id| id as i64))
    .bind(filter.author_id.map(|id| id as i64))
    .bind(filter.tag_id)
    .bind(filter.tag_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Sanitize free-text user input into a safe FTS5 MATCH expression (each alphanumeric token quoted
/// with prefix wildcard `*`, joined with implicit AND). Returns `None` if no searchable terms remain.
fn build_fts5_match_query(raw: &str) -> Option<String> {
    let terms: Vec<String> = raw
        .split_whitespace()
        .filter_map(|token| {
            let cleaned: String = token
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '_')
                .collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("\"{cleaned}\"*"))
            }
        })
        .take(16)
        .collect();

    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

pub async fn search_questions(
    pool: &SqlitePool,
    guild_id: u64,
    query: &str,
    status_filter: Option<&str>,
    category_id: Option<i64>,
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

    if let Some(fts_query) = build_fts5_match_query(trimmed) {
        let (total,): (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*)
            FROM qa_questions q
            INNER JOIN qa_questions_fts fts ON fts.rowid = q.id
            WHERE q.guild_id = ?
              AND qa_questions_fts MATCH ?
              AND (? IS NULL OR q.status = ?)
              AND (? IS NULL OR q.category_id = ?)
            "#,
        )
        .bind(guild_id as i64)
        .bind(&fts_query)
        .bind(status)
        .bind(status)
        .bind(category_id)
        .bind(category_id)
        .fetch_one(pool)
        .await?;

        let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
            "INNER JOIN qa_questions_fts fts ON fts.rowid = q.id \
             WHERE q.guild_id = ? \
             AND qa_questions_fts MATCH ? \
             AND (? IS NULL OR q.status = ?) \
             AND (? IS NULL OR q.category_id = ?) \
             ORDER BY bm25(qa_questions_fts), q.vote_score DESC, q.created_at DESC \
             LIMIT ? OFFSET ?"
        ))
        .bind(guild_id as i64)
        .bind(&fts_query)
        .bind(status)
        .bind(status)
        .bind(category_id)
        .bind(category_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;

        return Ok((rows, total));
    }

    // Fallback LIKE search for symbol/punctuation-only queries.
    let pattern = format!("%{trimmed}%");
    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_questions q
        WHERE q.guild_id = ?
          AND (q.title LIKE ? OR q.body LIKE ?)
          AND (? IS NULL OR q.status = ?)
          AND (? IS NULL OR q.category_id = ?)
        "#,
    )
    .bind(guild_id as i64)
    .bind(&pattern)
    .bind(&pattern)
    .bind(status)
    .bind(status)
    .bind(category_id)
    .bind(category_id)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaQuestionRow> = sqlx::query_as(question_select_sql!(
        "WHERE q.guild_id = ? \
         AND (q.title LIKE ? OR q.body LIKE ?) \
         AND (? IS NULL OR q.status = ?) \
         AND (? IS NULL OR q.category_id = ?) \
         ORDER BY q.vote_score DESC, q.created_at DESC \
         LIMIT ? OFFSET ?"
    ))
    .bind(guild_id as i64)
    .bind(&pattern)
    .bind(&pattern)
    .bind(status)
    .bind(status)
    .bind(category_id)
    .bind(category_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Author edits their own question. Editing an `approved` or `rejected` question returns it to
/// `pending` moderation review. Closed questions cannot be edited.
pub async fn edit_question(
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
    actor_id: u64,
    new_title: &str,
    new_body: &str,
    new_tag_ids: Option<&[i64]>,
) -> QaResult<(QaQuestionRow, bool)> {
    let (clean_title, clean_body) = validate_title_and_body(new_title, new_body)?;

    let existing = get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if existing.author_id != actor_id as i64 {
        return Err(QaError::Forbidden(
            "Only the question author can edit this question.".to_string(),
        ));
    }
    if existing.status == "closed" {
        return Err(QaError::Conflict(
            "Closed questions cannot be edited.".to_string(),
        ));
    }

    let returned_to_pending = existing.status != "pending";

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET title = ?,
            body = ?,
            status = 'pending',
            moderated_by = NULL,
            moderated_at = NULL,
            moderation_reason = NULL,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(&clean_title)
    .bind(&clean_body)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    if let Some(tags) = new_tag_ids {
        super::taxonomy::set_question_tags(pool, guild_id, question_id, tags).await?;
    }

    let updated = get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found after edit.".to_string()))?;

    Ok((updated, returned_to_pending))
}

/// Toggle whether the author's display name is shown publicly on their question.
pub async fn set_question_attribution(
    pool: &SqlitePool,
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
        SET show_author_name = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(if show_author_name { 1i64 } else { 0i64 })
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
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
    moderator_id: u64,
    new_status: &str,
    reason: Option<&str>,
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

    let existing = get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if existing.author_id == moderator_id as i64 {
        return Err(QaError::Forbidden(
            "You cannot moderate your own question. Another staff member must review it."
                .to_string(),
        ));
    }
    if existing.status == "closed" {
        return Err(QaError::Conflict(
            "This question is closed and cannot be approved or rejected.".to_string(),
        ));
    }

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET status = ?,
            moderated_by = ?,
            moderated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
            moderation_reason = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(new_status)
    .bind(moderator_id as i64)
    .bind(&clean_reason)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))
}

/// Moderator closes a question with a required public close reason and an optional internal staff note.
pub async fn close_question(
    pool: &SqlitePool,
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

    let existing = get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if existing.status == "closed" {
        return Err(QaError::Conflict(
            "This question is already closed.".to_string(),
        ));
    }

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET status = 'closed',
            closed_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
            closed_by = ?,
            close_reason = ?,
            internal_close_note = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(moderator_id as i64)
    .bind(clean_reason)
    .bind(&clean_internal)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))
}

pub async fn set_question_mod_alert_message(
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
    channel_id: u64,
    message_id: u64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_questions
        SET mod_alert_channel_id = ?, mod_alert_message_id = ?
        WHERE id = ? AND guild_id = ?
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

pub async fn count_pending_items(pool: &SqlitePool, guild_id: u64) -> QaResult<QaPendingCounts> {
    let (pending_questions,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM qa_questions WHERE guild_id = ? AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    let (pending_answers,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM qa_answers WHERE guild_id = ? AND status = 'pending'")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;

    Ok(QaPendingCounts {
        pending_questions,
        pending_answers,
        total_pending: pending_questions + pending_answers,
    })
}
