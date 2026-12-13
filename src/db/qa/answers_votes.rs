use chrono::{Duration, Utc};
use sqlx::PgPool;

use crate::serde_snowflake::truncate_chars;

use super::{
    BODY_MAX_LEN, BODY_MIN_LEN, MOD_REASON_MAX_LEN, QaAnswerRow, QaError, QaPendingAnswerRow,
    QaResult, QaVoteOutcome, VoteTarget, settings,
};

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db_err| db_err.code())
        .is_some_and(|code| code == "23505")
}

macro_rules! answer_select_sql {
    ($suffix:literal) => {
        concat!(
            "SELECT id, question_id, guild_id, author_id, ",
            "show_author_name, ",
            "body, status, is_accepted, ",
            "vote_score, moderated_by, moderated_at, moderation_reason, ",
            "mod_alert_channel_id, mod_alert_message_id, source, forum_message_id, created_at, updated_at ",
            "FROM qa_answers ",
            $suffix
        )
    };
}

pub async fn get_answer(
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
) -> QaResult<Option<QaAnswerRow>> {
    let row: Option<QaAnswerRow> =
        sqlx::query_as(answer_select_sql!("WHERE guild_id = $1 AND id = $2"))
            .bind(guild_id as i64)
            .bind(answer_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

pub async fn submit_answer(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    author_id: u64,
    body: &str,
    show_author_name: bool,
) -> QaResult<QaAnswerRow> {
    let clean_body = body.trim();
    let len = clean_body.chars().count();
    if !(BODY_MIN_LEN..=BODY_MAX_LEN).contains(&len) {
        return Err(QaError::Validation(format!(
            "Answer must be between {BODY_MIN_LEN} and {BODY_MAX_LEN} characters."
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
    let lock_key = format!("qa_a:{guild_id}:{author_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0::bigint))")
        .bind(&lock_key)
        .execute(&mut *tx)
        .await?;

    let (q_status, cat_enabled): (String, bool) = sqlx::query_as(
        r#"
        SELECT q.status, c.enabled
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id AND c.guild_id = q.guild_id
        WHERE q.id = $1 AND q.guild_id = $2
        FOR UPDATE OF q
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if !cat_enabled {
        return Err(QaError::Conflict(
            "This question's category is currently disabled and not accepting new answers."
                .to_string(),
        ));
    }
    if q_status == "closed" {
        return Err(QaError::Conflict(
            "This question is closed and no longer accepting new answers.".to_string(),
        ));
    }
    if q_status != "approved" {
        return Err(QaError::Conflict(
            "Only approved questions can be answered.".to_string(),
        ));
    }

    let already: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM qa_answers WHERE question_id = $1 AND author_id = $2 AND source = 'modal'",
    )
    .bind(question_id)
    .bind(author_id as i64)
    .fetch_optional(&mut *tx)
    .await?;
    if already.is_some() {
        return Err(QaError::Conflict(
            "You have already submitted an answer to this question.".to_string(),
        ));
    }

    let since_24h = (Utc::now() - Duration::hours(24))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let (answered_today,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_answers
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

    if answered_today >= cfg.answers_per_day {
        return Err(QaError::RateLimited(format!(
            "You've reached the limit of {} answers in 24 hours. Please try again later.",
            cfg.answers_per_day
        )));
    }

    let inserted: Result<(i64,), sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO qa_answers (question_id, guild_id, author_id, show_author_name, body, status)
        VALUES ($1, $2, $3, $4, $5, 'pending')
        RETURNING id
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .bind(show_author_name)
    .bind(clean_body)
    .fetch_one(&mut *tx)
    .await;

    let (answer_id,) = match inserted {
        Ok(row) => row,
        Err(err) if is_unique_violation(&err) => {
            return Err(QaError::Conflict(
                "You have already submitted an answer to this question.".to_string(),
            ));
        }
        Err(err) => return Err(err.into()),
    };

    tx.commit().await?;

    get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found after creation.".to_string()))
}

/// List answers for a question. Public callers pass `only_approved = true`.
pub async fn list_answers(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    only_approved: bool,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaAnswerRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_answers
        WHERE guild_id = $1
          AND question_id = $2
          AND (NOT $3 OR status = 'approved')
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_id)
    .bind(only_approved)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaAnswerRow> = sqlx::query_as(answer_select_sql!(
        "WHERE guild_id = $1 AND question_id = $2 AND (NOT $3 OR status = 'approved') \
         ORDER BY is_accepted DESC, vote_score DESC, created_at ASC, id ASC LIMIT $4 OFFSET $5"
    ))
    .bind(guild_id as i64)
    .bind(question_id)
    .bind(only_approved)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Pending answers joined with their parent question title so moderators have full context.
pub async fn list_pending_answers(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaPendingAnswerRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);

    let (total,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM qa_answers WHERE guild_id = $1 AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaPendingAnswerRow> = sqlx::query_as(
        r#"
        SELECT
            a.id,
            a.question_id,
            q.title AS question_title,
            a.guild_id,
            a.author_id,
            a.show_author_name,
            a.body,
            a.status,
            a.vote_score,
            a.created_at,
            a.updated_at
        FROM qa_answers a
        INNER JOIN qa_questions q ON q.id = a.question_id
        WHERE a.guild_id = $1 AND a.status = 'pending'
        ORDER BY a.created_at ASC, a.id ASC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// List a member's own Q&A answers across all statuses (with parent question title).
pub async fn list_user_answers(
    pool: &PgPool,
    guild_id: u64,
    author_id: u64,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaPendingAnswerRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);

    let (total,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM qa_answers WHERE guild_id = $1 AND author_id = $2")
            .bind(guild_id as i64)
            .bind(author_id as i64)
            .fetch_one(pool)
            .await?;

    let rows: Vec<QaPendingAnswerRow> = sqlx::query_as(
        r#"
        SELECT
            a.id,
            a.question_id,
            q.title AS question_title,
            a.guild_id,
            a.author_id,
            a.show_author_name,
            a.body,
            a.status,
            a.vote_score,
            a.created_at,
            a.updated_at
        FROM qa_answers a
        INNER JOIN qa_questions q ON q.id = a.question_id
        WHERE a.guild_id = $1 AND a.author_id = $2
        ORDER BY a.created_at DESC, a.id DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Moderator approves or rejects an answer. Enforces self-review prevention and atomically keeps
/// `qa_questions.answer_count` synced with approved answers while locking parent question first.
pub async fn moderate_answer(
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
    moderator_id: u64,
    new_status: &str,
    reason: Option<&str>,
) -> QaResult<QaAnswerRow> {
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

    // Resolve parent question ID first, then lock qa_questions before qa_answers consistently.
    let (question_id,): (i64,) =
        sqlx::query_as("SELECT question_id FROM qa_answers WHERE guild_id = $1 AND id = $2")
            .bind(guild_id as i64)
            .bind(answer_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    let _: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE")
            .bind(question_id)
            .bind(guild_id as i64)
            .fetch_optional(&mut *tx)
            .await?;

    let (existing_author_id,): (i64,) = sqlx::query_as(
        "SELECT author_id FROM qa_answers WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(answer_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    if existing_author_id == moderator_id as i64 {
        return Err(QaError::Forbidden(
            "You cannot moderate your own answer. Another staff member must review it.".to_string(),
        ));
    }

    sqlx::query(
        r#"
        UPDATE qa_answers
        SET status = $1,
            is_accepted = CASE WHEN $1 != 'approved' THEN FALSE ELSE is_accepted END,
            moderated_by = $2,
            moderated_at = utc_now_iso(),
            moderation_reason = $3,
            updated_at = utc_now_iso()
        WHERE id = $4 AND guild_id = $5
        "#,
    )
    .bind(new_status)
    .bind(moderator_id as i64)
    .bind(&clean_reason)
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    if new_status != "approved" {
        sqlx::query(
            r#"
            UPDATE qa_questions
            SET accepted_answer_id = NULL
            WHERE id = $1 AND guild_id = $2 AND accepted_answer_id = $3
            "#,
        )
        .bind(question_id)
        .bind(guild_id as i64)
        .bind(answer_id)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET answer_count = (
            SELECT COUNT(*) FROM qa_answers
            WHERE question_id = $1 AND status = 'approved'
        ),
        updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))
}

/// Question author marks an approved answer as the accepted solution.
/// Locks both parent `qa_questions` and target `qa_answers` inside one transaction.
pub async fn accept_answer(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    answer_id: i64,
    actor_id: u64,
) -> QaResult<QaAnswerRow> {
    let mut tx = pool.begin().await?;

    let (q_author_id, q_status, cat_enabled): (i64, String, bool) = sqlx::query_as(
        r#"
        SELECT q.author_id, q.status, c.enabled
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id AND c.guild_id = q.guild_id
        WHERE q.id = $1 AND q.guild_id = $2
        FOR UPDATE OF q
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if q_author_id != actor_id as i64 {
        return Err(QaError::Forbidden(
            "Only the question author can accept an answer.".to_string(),
        ));
    }
    if !cat_enabled {
        return Err(QaError::Conflict(
            "This question's category is currently disabled.".to_string(),
        ));
    }
    if q_status != "approved" {
        return Err(QaError::Conflict(
            "Answers can only be accepted on open, approved questions.".to_string(),
        ));
    }

    let (a_question_id, a_status): (i64, String) = sqlx::query_as(
        "SELECT question_id, status FROM qa_answers WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(answer_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    if a_question_id != question_id {
        return Err(QaError::NotFound(
            "That answer does not belong to this question.".to_string(),
        ));
    }
    if a_status != "approved" {
        return Err(QaError::Conflict(
            "Only approved answers can be accepted.".to_string(),
        ));
    }

    sqlx::query(
        "UPDATE qa_answers SET is_accepted = FALSE WHERE question_id = $1 AND guild_id = $2",
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE qa_answers
        SET is_accepted = TRUE, updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET accepted_answer_id = $1, updated_at = utc_now_iso()
        WHERE id = $2 AND guild_id = $3
        "#,
    )
    .bind(answer_id)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))
}

pub async fn set_answer_attribution(
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
    actor_id: u64,
    show_author_name: bool,
) -> QaResult<QaAnswerRow> {
    let existing = get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    if existing.author_id != actor_id as i64 {
        return Err(QaError::Forbidden(
            "Only the answer author can change name visibility.".to_string(),
        ));
    }
    if existing.source == "forum" && !show_author_name {
        return Err(QaError::Validation(
            "Direct Discord Forum replies cannot be made anonymous because Discord displays your account on the message."
                .to_string(),
        ));
    }

    sqlx::query(
        r#"
        UPDATE qa_answers
        SET show_author_name = $1,
            updated_at = utc_now_iso()
        WHERE id = $2 AND guild_id = $3
        "#,
    )
    .bind(show_author_name)
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))
}

pub async fn set_answer_mod_alert_message(
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
    channel_id: u64,
    message_id: u64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_answers
        SET mod_alert_channel_id = $1, mod_alert_message_id = $2
        WHERE id = $3 AND guild_id = $4
        "#,
    )
    .bind(channel_id as i64)
    .bind(message_id as i64)
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_answer_forum_message(
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
    forum_message_id: u64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_answers
        SET forum_message_id = $1
        WHERE id = $2 AND guild_id = $3
        "#,
    )
    .bind(forum_message_id as i64)
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_answer_forum_message(
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
) -> QaResult<()> {
    let mut tx = pool.begin().await?;
    let existing_mid: Option<(Option<i64>,)> = sqlx::query_as(
        "SELECT forum_message_id FROM qa_answers WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(answer_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((Some(mid),)) = existing_mid {
        sqlx::query(
            r#"
            INSERT INTO qa_deleted_forum_messages (guild_id, forum_message_id)
            VALUES ($1, $2)
            ON CONFLICT (guild_id, forum_message_id) DO NOTHING
            "#,
        )
        .bind(guild_id as i64)
        .bind(mid)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        r#"
        UPDATE qa_answers
        SET forum_message_id = NULL,
            updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Clear a stale `forum_message_id` for a bot-managed modal answer card when Discord returns 404,
/// without inserting into `qa_deleted_forum_messages`, so it can be re-posted cleanly (`QA-09`).
pub async fn clear_answer_forum_message_link_only(
    pool: &PgPool,
    guild_id: u64,
    answer_id: i64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_answers
        SET forum_message_id = NULL,
            updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2 AND source <> 'forum'
        "#,
    )
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Permanently delete a Q&A answer/response by ID (modal or Forum reply).
/// Atomically tombstones any linked Forum message ID, clears `accepted_answer_id`, deletes its
/// votes, removes the row, and recomputes `qa_questions.answer_count`.
pub async fn delete_answer(pool: &PgPool, guild_id: u64, answer_id: i64) -> QaResult<QaAnswerRow> {
    let mut tx = pool.begin().await?;

    let (question_id,): (i64,) =
        sqlx::query_as("SELECT question_id FROM qa_answers WHERE guild_id = $1 AND id = $2")
            .bind(guild_id as i64)
            .bind(answer_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    // Consistent lock ordering: parent question before child answer.
    let _: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE")
            .bind(question_id)
            .bind(guild_id as i64)
            .fetch_optional(&mut *tx)
            .await?;

    let existing: QaAnswerRow = sqlx::query_as(answer_select_sql!(
        "WHERE guild_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(guild_id as i64)
    .bind(answer_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    if let Some(mid) = existing.forum_message_id {
        sqlx::query(
            r#"
            INSERT INTO qa_deleted_forum_messages (guild_id, forum_message_id)
            VALUES ($1, $2)
            ON CONFLICT (guild_id, forum_message_id) DO NOTHING
            "#,
        )
        .bind(guild_id as i64)
        .bind(mid)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET accepted_answer_id = NULL
        WHERE id = $1 AND guild_id = $2 AND accepted_answer_id = $3
        "#,
    )
    .bind(existing.question_id)
    .bind(guild_id as i64)
    .bind(answer_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM qa_votes WHERE target_type = 'answer' AND target_id = $1")
        .bind(answer_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("DELETE FROM qa_answers WHERE id = $1 AND guild_id = $2")
        .bind(answer_id)
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET answer_count = (
            SELECT COUNT(*) FROM qa_answers
            WHERE question_id = $1 AND status = 'approved'
        ),
        updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(existing.question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(existing)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QaForumReplyRecord {
    pub id: i64,
    pub forum_message_id: i64,
    pub body: String,
    pub is_accepted: bool,
}

/// List all recorded direct Forum reply rows (`source = 'forum'`) for a question so downtime
/// reconciliation can diff Discord history against persisted records (adds, edits, and deletes).
pub async fn list_forum_reply_records(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<Vec<QaForumReplyRecord>> {
    let rows: Vec<QaForumReplyRecord> = sqlx::query_as(
        r#"
        SELECT id, forum_message_id, body, is_accepted
        FROM qa_answers
        WHERE guild_id = $1
          AND question_id = $2
          AND source = 'forum'
          AND forum_message_id IS NOT NULL
        ORDER BY id ASC
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Record a direct Discord Forum text reply from a member as an auto-approved Q&A answer.
/// Idempotent on `(guild_id, forum_message_id)`: returns `Ok(None)` if the message was already
/// recorded, tombstoned as deleted, or if the parent question does not belong to `guild_id` / is not `approved`.
pub async fn record_forum_reply(
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
    author_id: u64,
    forum_message_id: u64,
    body: &str,
    created_at_iso: Option<&str>,
) -> QaResult<Option<QaAnswerRow>> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let clean_body = truncate_chars(trimmed, BODY_MAX_LEN);

    let mut tx = pool.begin().await?;

    if !super::write_allowed(&mut tx, guild_id, author_id, "qa_participation").await? {
        return Ok(None);
    }

    // Lock parent question and confirm guild ownership & approved status.
    let q_status: Option<(String,)> = sqlx::query_as(
        "SELECT status FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .fetch_optional(&mut *tx)
    .await?;
    match q_status {
        Some((ref s,)) if s == "approved" => {}
        _ => {
            tx.commit().await?;
            return Ok(None);
        }
    }

    // Refuse to resurrect a previously deleted Forum reply message.
    let tombstoned: Option<(i64,)> = sqlx::query_as(
        "SELECT 1::bigint FROM qa_deleted_forum_messages WHERE guild_id = $1 AND forum_message_id = $2",
    )
    .bind(guild_id as i64)
    .bind(forum_message_id as i64)
    .fetch_optional(&mut *tx)
    .await?;
    if tombstoned.is_some() {
        tx.commit().await?;
        return Ok(None);
    }

    let inserted_id: Option<(i64,)> = match created_at_iso {
        Some(ts) => {
            sqlx::query_as(
                r#"
                INSERT INTO qa_answers (
                    question_id, guild_id, author_id, show_author_name,
                    body, status, source, forum_message_id, created_at, updated_at
                )
                VALUES ($1, $2, $3, TRUE, $4, 'approved', 'forum', $5, $6, $6)
                ON CONFLICT (guild_id, forum_message_id) WHERE forum_message_id IS NOT NULL
                DO NOTHING
                RETURNING id
                "#,
            )
            .bind(question_id)
            .bind(guild_id as i64)
            .bind(author_id as i64)
            .bind(&clean_body)
            .bind(forum_message_id as i64)
            .bind(ts)
            .fetch_optional(&mut *tx)
            .await?
        }
        None => {
            sqlx::query_as(
                r#"
                INSERT INTO qa_answers (
                    question_id, guild_id, author_id, show_author_name,
                    body, status, source, forum_message_id
                )
                VALUES ($1, $2, $3, TRUE, $4, 'approved', 'forum', $5)
                ON CONFLICT (guild_id, forum_message_id) WHERE forum_message_id IS NOT NULL
                DO NOTHING
                RETURNING id
                "#,
            )
            .bind(question_id)
            .bind(guild_id as i64)
            .bind(author_id as i64)
            .bind(&clean_body)
            .bind(forum_message_id as i64)
            .fetch_optional(&mut *tx)
            .await?
        }
    };

    let Some((answer_id,)) = inserted_id else {
        tx.commit().await?;
        return Ok(None);
    };

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET answer_count = (
            SELECT COUNT(*) FROM qa_answers
            WHERE question_id = $1 AND status = 'approved'
        ),
        updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    get_answer(pool, guild_id, answer_id).await
}

/// Update the body of an already-recorded direct Forum reply when its Discord message is edited.
/// Returns `Ok(Some(updated))` when a matching `source = 'forum'` answer was updated.
pub async fn update_forum_reply_body(
    pool: &PgPool,
    guild_id: u64,
    forum_message_id: u64,
    new_body: &str,
) -> QaResult<Option<QaAnswerRow>> {
    let trimmed = new_body.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let clean_body = truncate_chars(trimmed, BODY_MAX_LEN);

    // Resolve the author from the stored row, including on the snapshot path.
    // Do not lock the answer before the member lock. Recheck its owner in the UPDATE.
    let mut tx = pool.begin().await?;
    let author: Option<i64> = sqlx::query_scalar(
        "SELECT author_id FROM qa_answers
         WHERE guild_id = $1 AND forum_message_id = $2 AND source = 'forum' AND author_id > 0",
    )
    .bind(guild_id as i64)
    .bind(forum_message_id as i64)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(author) = author else {
        return Ok(None);
    };
    if !super::write_allowed(&mut tx, guild_id, author as u64, "qa_participation").await? {
        return Ok(None);
    }
    let updated_id: Option<(i64,)> = sqlx::query_as(
        r#"
        UPDATE qa_answers
        SET body = $1,
            updated_at = utc_now_iso()
        WHERE guild_id = $2
          AND forum_message_id = $3
          AND source = 'forum'
          AND author_id = $4 AND author_id > 0
          AND NOT EXISTS (
              SELECT 1 FROM qa_deleted_forum_messages
              WHERE guild_id = $2 AND forum_message_id = $3
          )
          AND body IS DISTINCT FROM $1
        RETURNING id
        "#,
    )
    .bind(&clean_body)
    .bind(guild_id as i64)
    .bind(forum_message_id as i64)
    .bind(author)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;

    match updated_id {
        Some((answer_id,)) => get_answer(pool, guild_id, answer_id).await,
        None => Ok(None),
    }
}

/// Remove a recorded direct Forum reply when its Discord message is deleted.
/// Clears `accepted_answer_id` if applicable, removes its votes, and recomputes `answer_count`.
/// Returns `Ok(Some(question_id))` if a recorded Forum reply was deleted.
pub async fn delete_forum_reply_by_message(
    pool: &PgPool,
    guild_id: u64,
    forum_message_id: u64,
) -> QaResult<Option<i64>> {
    let mut tx = pool.begin().await?;

    let lookup: Option<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT id, question_id
        FROM qa_answers
        WHERE guild_id = $1
          AND forum_message_id = $2
          AND source = 'forum'
        "#,
    )
    .bind(guild_id as i64)
    .bind(forum_message_id as i64)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((_, question_id)) = lookup else {
        tx.commit().await?;
        return Ok(None);
    };

    // Consistent lock ordering: parent question before child answer.
    let _: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM qa_questions WHERE id = $1 AND guild_id = $2 FOR UPDATE")
            .bind(question_id)
            .bind(guild_id as i64)
            .fetch_optional(&mut *tx)
            .await?;

    let existing: Option<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT id, question_id
        FROM qa_answers
        WHERE guild_id = $1
          AND forum_message_id = $2
          AND source = 'forum'
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(forum_message_id as i64)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((answer_id, question_id)) = existing else {
        tx.commit().await?;
        return Ok(None);
    };

    sqlx::query(
        r#"
        INSERT INTO qa_deleted_forum_messages (guild_id, forum_message_id)
        VALUES ($1, $2)
        ON CONFLICT (guild_id, forum_message_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .bind(forum_message_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET accepted_answer_id = NULL
        WHERE id = $1 AND guild_id = $2 AND accepted_answer_id = $3
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .bind(answer_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM qa_votes WHERE target_type = 'answer' AND target_id = $1")
        .bind(answer_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("DELETE FROM qa_answers WHERE id = $1 AND guild_id = $2")
        .bind(answer_id)
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET answer_count = (
            SELECT COUNT(*) FROM qa_answers
            WHERE question_id = $1 AND status = 'approved'
        ),
        updated_at = utc_now_iso()
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(Some(question_id))
}

pub async fn get_user_vote(
    pool: &PgPool,
    voter_id: u64,
    target_type: VoteTarget,
    target_id: i64,
) -> QaResult<Option<i64>> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT value FROM qa_votes WHERE voter_id = $1 AND target_type = $2 AND target_id = $3",
    )
    .bind(voter_id as i64)
    .bind(target_type.as_str())
    .bind(target_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(v,)| v))
}

/// Fetch a single voter's existing votes for a question and a batch of answer IDs.
pub async fn list_user_votes_for_question(
    pool: &PgPool,
    voter_id: u64,
    question_id: i64,
    answer_ids: &[i64],
) -> QaResult<(Option<i64>, std::collections::HashMap<i64, i64>)> {
    let q_vote = get_user_vote(pool, voter_id, VoteTarget::Question, question_id).await?;
    let mut answer_votes = std::collections::HashMap::new();
    if !answer_ids.is_empty() {
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            r#"
            SELECT target_id, value
            FROM qa_votes
            WHERE voter_id = $1
              AND target_type = 'answer'
              AND target_id = ANY($2)
            "#,
        )
        .bind(voter_id as i64)
        .bind(answer_ids)
        .fetch_all(pool)
        .await?;
        for (aid, val) in rows {
            answer_votes.insert(aid, val);
        }
    }
    Ok((q_vote, answer_votes))
}

/// Cast, toggle off, or flip a vote (`+1` or `-1`) on an approved question or answer.
/// Locks the target row `FOR UPDATE` inside the transaction and enforces the per-`(voter, target)`
/// rate limit across all vote state changes (insert, remove, and flip).
pub async fn cast_vote<F>(
    pool: &PgPool,
    guild_id: u64,
    voter_id: u64,
    target_type: VoteTarget,
    target_id: i64,
    value: i64,
    mut check_vote_change_allowed: F,
) -> QaResult<QaVoteOutcome>
where
    F: FnMut() -> bool,
{
    if value != 1 && value != -1 {
        return Err(QaError::Validation(
            "Vote direction must be upvote (+1) or downvote (-1).".to_string(),
        ));
    }

    let cfg = settings::get_settings(pool, guild_id).await?;
    if !cfg.enabled {
        return Err(QaError::Forbidden(
            "The Q&A system is currently disabled.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;

    if !super::write_allowed(&mut tx, guild_id, voter_id, "qa_participation").await? {
        return Err(QaError::Forbidden(
            "Q&A participation is paused.".to_string(),
        ));
    }

    // Lock the target question/answer row FOR UPDATE so concurrent voters cannot lose score updates
    // and status/ownership checks are atomic with the vote write.
    match target_type {
        VoteTarget::Question => {
            let (author_id, status, cat_enabled): (i64, String, bool) = sqlx::query_as(
                r#"
                SELECT q.author_id, q.status, c.enabled
                FROM qa_questions q
                INNER JOIN qa_categories c ON c.id = q.category_id AND c.guild_id = q.guild_id
                WHERE q.id = $1 AND q.guild_id = $2
                FOR UPDATE OF q
                "#,
            )
            .bind(target_id)
            .bind(guild_id as i64)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

            if !cat_enabled {
                return Err(QaError::Conflict(
                    "Voting is unavailable because this question's category is disabled."
                        .to_string(),
                ));
            }
            if status != "approved" && status != "closed" {
                return Err(QaError::Conflict(
                    "You can only vote on approved questions.".to_string(),
                ));
            }
            if author_id == voter_id as i64 {
                return Err(QaError::Validation(
                    "You cannot vote on your own question.".to_string(),
                ));
            }
        }
        VoteTarget::Answer => {
            let (author_id, status, q_status, cat_enabled): (i64, String, String, bool) =
                sqlx::query_as(
                    r#"
                    SELECT a.author_id, a.status, q.status, c.enabled
                    FROM qa_answers a
                    INNER JOIN qa_questions q ON q.id = a.question_id AND q.guild_id = a.guild_id
                    INNER JOIN qa_categories c ON c.id = q.category_id AND c.guild_id = q.guild_id
                    WHERE a.id = $1 AND a.guild_id = $2
                    FOR UPDATE OF a
                    "#,
                )
                .bind(target_id)
                .bind(guild_id as i64)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

            if !cat_enabled {
                return Err(QaError::Conflict(
                    "Voting is unavailable because this question's category is disabled."
                        .to_string(),
                ));
            }
            if q_status != "approved" {
                return Err(QaError::Conflict(
                    "You can only vote on answers to approved questions.".to_string(),
                ));
            }
            if status != "approved" {
                return Err(QaError::Conflict(
                    "You can only vote on approved answers.".to_string(),
                ));
            }
            if author_id == voter_id as i64 {
                return Err(QaError::Validation(
                    "You cannot vote on your own answer.".to_string(),
                ));
            }
        }
    }

    let existing: Option<(i64,)> = sqlx::query_as(
        "SELECT value FROM qa_votes WHERE voter_id = $1 AND target_type = $2 AND target_id = $3 FOR UPDATE",
    )
    .bind(voter_id as i64)
    .bind(target_type.as_str())
    .bind(target_id)
    .fetch_optional(&mut *tx)
    .await?;

    // Enforce the per-(voter, target) rate limit on ALL vote mutations (insert, remove, and flip)
    // so callers cannot bypass VOTE_FLIPS_PER_HOUR via +1 -> toggle-off -> -1 loops.
    if !check_vote_change_allowed() {
        return Err(QaError::RateLimited(
            "You've changed your vote on this item too many times in the last hour. Please wait a bit before voting again."
                .to_string(),
        ));
    }

    let (current_vote, was_flip) = match existing {
        None => {
            let insert_res = sqlx::query(
                r#"
                INSERT INTO qa_votes (voter_id, target_type, target_id, guild_id, value)
                VALUES ($1, $2, $3, $4, $5)
                "#,
            )
            .bind(voter_id as i64)
            .bind(target_type.as_str())
            .bind(target_id)
            .bind(guild_id as i64)
            .bind(value)
            .execute(&mut *tx)
            .await;
            if let Err(err) = insert_res {
                if is_unique_violation(&err) {
                    return Err(QaError::Conflict(
                        "Your vote was updated concurrently; please try again.".to_string(),
                    ));
                }
                return Err(err.into());
            }
            (Some(value), false)
        }
        Some((prev,)) if prev == value => {
            sqlx::query(
                "DELETE FROM qa_votes WHERE voter_id = $1 AND target_type = $2 AND target_id = $3",
            )
            .bind(voter_id as i64)
            .bind(target_type.as_str())
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            (None, false)
        }
        Some(_) => {
            sqlx::query(
                r#"
                UPDATE qa_votes
                SET value = $1, updated_at = utc_now_iso()
                WHERE voter_id = $2 AND target_type = $3 AND target_id = $4
                "#,
            )
            .bind(value)
            .bind(voter_id as i64)
            .bind(target_type.as_str())
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            (Some(value), true)
        }
    };

    let (new_score,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(value), 0)::bigint FROM qa_votes WHERE target_type = $1 AND target_id = $2",
    )
    .bind(target_type.as_str())
    .bind(target_id)
    .fetch_one(&mut *tx)
    .await?;

    match target_type {
        VoteTarget::Question => {
            sqlx::query("UPDATE qa_questions SET vote_score = $1 WHERE id = $2 AND guild_id = $3")
                .bind(new_score)
                .bind(target_id)
                .bind(guild_id as i64)
                .execute(&mut *tx)
                .await?;
        }
        VoteTarget::Answer => {
            sqlx::query("UPDATE qa_answers SET vote_score = $1 WHERE id = $2 AND guild_id = $3")
                .bind(new_score)
                .bind(target_id)
                .bind(guild_id as i64)
                .execute(&mut *tx)
                .await?;
        }
    }

    tx.commit().await?;

    Ok(QaVoteOutcome {
        current_vote,
        new_score,
        was_flip,
    })
}
