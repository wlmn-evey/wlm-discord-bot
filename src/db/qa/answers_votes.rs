use sqlx::SqlitePool;

use super::{
    BODY_MAX_LEN, BODY_MIN_LEN, MOD_REASON_MAX_LEN, QaAnswerRow, QaError, QaPendingAnswerRow,
    QaResult, QaVoteOutcome, VoteTarget, questions, settings,
};

macro_rules! answer_select_sql {
    ($suffix:literal) => {
        concat!(
            "SELECT id, question_id, guild_id, author_id, ",
            "CAST(show_author_name AS BOOLEAN) AS show_author_name, ",
            "body, status, CAST(is_accepted AS BOOLEAN) AS is_accepted, ",
            "vote_score, moderated_by, moderated_at, moderation_reason, ",
            "mod_alert_channel_id, mod_alert_message_id, created_at, updated_at ",
            "FROM qa_answers ",
            $suffix
        )
    };
}

pub async fn get_answer(
    pool: &SqlitePool,
    guild_id: u64,
    answer_id: i64,
) -> QaResult<Option<QaAnswerRow>> {
    let row: Option<QaAnswerRow> =
        sqlx::query_as(answer_select_sql!("WHERE guild_id = ? AND id = ?"))
            .bind(guild_id as i64)
            .bind(answer_id)
            .fetch_optional(pool)
            .await?;
    Ok(row)
}

pub async fn submit_answer(
    pool: &SqlitePool,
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

    let question = questions::get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if question.status == "closed" {
        return Err(QaError::Conflict(
            "This question is closed and no longer accepting new answers.".to_string(),
        ));
    }
    if question.status != "approved" {
        return Err(QaError::Conflict(
            "Only approved questions can be answered.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;

    // Check one-answer-per-user-per-question rule explicitly for a clear message.
    let already: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM qa_answers WHERE question_id = ? AND author_id = ?")
            .bind(question_id)
            .bind(author_id as i64)
            .fetch_optional(&mut *tx)
            .await?;
    if already.is_some() {
        return Err(QaError::Conflict(
            "You have already submitted an answer to this question.".to_string(),
        ));
    }

    // Enforce daily answers-per-user cap (trailing 24h).
    let (answered_today,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_answers
        WHERE guild_id = ?
          AND author_id = ?
          AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-24 hours')
        "#,
    )
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if answered_today >= cfg.answers_per_day {
        return Err(QaError::RateLimited(format!(
            "You've reached the limit of {} answers in 24 hours. Please try again later.",
            cfg.answers_per_day
        )));
    }

    let (answer_id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO qa_answers (question_id, guild_id, author_id, show_author_name, body, status)
        VALUES (?, ?, ?, ?, ?, 'pending')
        RETURNING id
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .bind(author_id as i64)
    .bind(if show_author_name { 1i64 } else { 0i64 })
    .bind(clean_body)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found after creation.".to_string()))
}

/// List answers for a question. Public callers pass `only_approved = true` so pending/rejected
/// answers can never leak; staff callers opt into `only_approved = false`.
pub async fn list_answers(
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
    only_approved: bool,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaAnswerRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);
    let approved_flag = if only_approved { 1i64 } else { 0i64 };

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM qa_answers
        WHERE guild_id = ?
          AND question_id = ?
          AND (? = 0 OR status = 'approved')
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_id)
    .bind(approved_flag)
    .fetch_one(pool)
    .await?;

    let rows: Vec<QaAnswerRow> = sqlx::query_as(answer_select_sql!(
        "WHERE guild_id = ? AND question_id = ? AND (? = 0 OR status = 'approved') \
         ORDER BY is_accepted DESC, vote_score DESC, created_at ASC, id ASC LIMIT ? OFFSET ?"
    ))
    .bind(guild_id as i64)
    .bind(question_id)
    .bind(approved_flag)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Pending answers joined with their parent question title so moderators have full context.
pub async fn list_pending_answers(
    pool: &SqlitePool,
    guild_id: u64,
    limit: i64,
    offset: i64,
) -> QaResult<(Vec<QaPendingAnswerRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);

    let (total,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM qa_answers WHERE guild_id = ? AND status = 'pending'")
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
            CAST(a.show_author_name AS BOOLEAN) AS show_author_name,
            a.body,
            a.status,
            a.vote_score,
            a.created_at,
            a.updated_at
        FROM qa_answers a
        INNER JOIN qa_questions q ON q.id = a.question_id
        WHERE a.guild_id = ? AND a.status = 'pending'
        ORDER BY a.created_at ASC, a.id ASC
        LIMIT ? OFFSET ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

/// Moderator approves or rejects an answer. Enforces self-review prevention and atomically keeps
/// `qa_questions.answer_count` synced with approved answers.
pub async fn moderate_answer(
    pool: &SqlitePool,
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

    let existing = get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    if existing.author_id == moderator_id as i64 {
        return Err(QaError::Forbidden(
            "You cannot moderate your own answer. Another staff member must review it.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;

    sqlx::query(
        r#"
        UPDATE qa_answers
        SET status = ?,
            is_accepted = CASE WHEN ? != 'approved' THEN 0 ELSE is_accepted END,
            moderated_by = ?,
            moderated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
            moderation_reason = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(new_status)
    .bind(new_status)
    .bind(moderator_id as i64)
    .bind(&clean_reason)
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    // If a previously accepted answer was rejected, clear accepted_answer_id on the question.
    if new_status != "approved" {
        sqlx::query(
            r#"
            UPDATE qa_questions
            SET accepted_answer_id = NULL
            WHERE id = ? AND accepted_answer_id = ?
            "#,
        )
        .bind(existing.question_id)
        .bind(answer_id)
        .execute(&mut *tx)
        .await?;
    }

    // Recompute exact approved answer_count for this question.
    sqlx::query(
        r#"
        UPDATE qa_questions
        SET answer_count = (
            SELECT COUNT(*) FROM qa_answers
            WHERE question_id = ? AND status = 'approved'
        ),
        updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ?
        "#,
    )
    .bind(existing.question_id)
    .bind(existing.question_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))
}

/// Question author marks an approved answer as the accepted solution.
pub async fn accept_answer(
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
    answer_id: i64,
    actor_id: u64,
) -> QaResult<QaAnswerRow> {
    let question = questions::get_question(pool, guild_id, question_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;

    if question.author_id != actor_id as i64 {
        return Err(QaError::Forbidden(
            "Only the question author can accept an answer.".to_string(),
        ));
    }
    if question.status != "approved" {
        return Err(QaError::Conflict(
            "Answers can only be accepted on open, approved questions.".to_string(),
        ));
    }

    let answer = get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;

    if answer.question_id != question_id {
        return Err(QaError::NotFound(
            "That answer does not belong to this question.".to_string(),
        ));
    }
    if answer.status != "approved" {
        return Err(QaError::Conflict(
            "Only approved answers can be accepted.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;

    // Unset any previously accepted answer on this question.
    sqlx::query("UPDATE qa_answers SET is_accepted = 0 WHERE question_id = ?")
        .bind(question_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE qa_answers
        SET is_accepted = 1, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE qa_questions
        SET accepted_answer_id = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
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
    pool: &SqlitePool,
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

    sqlx::query(
        r#"
        UPDATE qa_answers
        SET show_author_name = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(if show_author_name { 1i64 } else { 0i64 })
    .bind(answer_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))
}

pub async fn set_answer_mod_alert_message(
    pool: &SqlitePool,
    guild_id: u64,
    answer_id: i64,
    channel_id: u64,
    message_id: u64,
) -> QaResult<()> {
    sqlx::query(
        r#"
        UPDATE qa_answers
        SET mod_alert_channel_id = ?, mod_alert_message_id = ?
        WHERE id = ? AND guild_id = ?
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

pub async fn get_user_vote(
    pool: &SqlitePool,
    voter_id: u64,
    target_type: VoteTarget,
    target_id: i64,
) -> QaResult<Option<i64>> {
    let row: Option<(i64,)> = sqlx::query_as(
        "SELECT value FROM qa_votes WHERE voter_id = ? AND target_type = ? AND target_id = ?",
    )
    .bind(voter_id as i64)
    .bind(target_type.as_str())
    .bind(target_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(v,)| v))
}

/// Cast, toggle off, or flip a vote (`+1` or `-1`) on an approved question or answer.
/// `can_flip` is called only when flipping directly from `+1 ↔ -1`, allowing callers to enforce
/// the 3-flips-per-hour rate limit before committing.
pub async fn cast_vote<F>(
    pool: &SqlitePool,
    guild_id: u64,
    voter_id: u64,
    target_type: VoteTarget,
    target_id: i64,
    value: i64,
    mut check_flip_allowed: F,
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

    // Verify target exists, belongs to guild, is approved, and isn't self-owned.
    match target_type {
        VoteTarget::Question => {
            let q = questions::get_question(pool, guild_id, target_id)
                .await?
                .ok_or_else(|| QaError::NotFound("Question not found.".to_string()))?;
            if q.status != "approved" && q.status != "closed" {
                return Err(QaError::Conflict(
                    "You can only vote on approved questions.".to_string(),
                ));
            }
            if q.author_id == voter_id as i64 {
                return Err(QaError::Validation(
                    "You cannot vote on your own question.".to_string(),
                ));
            }
        }
        VoteTarget::Answer => {
            let a = get_answer(pool, guild_id, target_id)
                .await?
                .ok_or_else(|| QaError::NotFound("Answer not found.".to_string()))?;
            if a.status != "approved" {
                return Err(QaError::Conflict(
                    "You can only vote on approved answers.".to_string(),
                ));
            }
            if a.author_id == voter_id as i64 {
                return Err(QaError::Validation(
                    "You cannot vote on your own answer.".to_string(),
                ));
            }
        }
    }

    let mut tx = pool.begin().await?;

    let existing: Option<(i64,)> = sqlx::query_as(
        "SELECT value FROM qa_votes WHERE voter_id = ? AND target_type = ? AND target_id = ?",
    )
    .bind(voter_id as i64)
    .bind(target_type.as_str())
    .bind(target_id)
    .fetch_optional(&mut *tx)
    .await?;

    let (current_vote, was_flip) = match existing {
        None => {
            sqlx::query(
                r#"
                INSERT INTO qa_votes (voter_id, target_type, target_id, guild_id, value)
                VALUES (?, ?, ?, ?, ?)
                "#,
            )
            .bind(voter_id as i64)
            .bind(target_type.as_str())
            .bind(target_id)
            .bind(guild_id as i64)
            .bind(value)
            .execute(&mut *tx)
            .await?;
            (Some(value), false)
        }
        Some((prev,)) if prev == value => {
            // Clicking the same direction toggles the vote off (always free).
            sqlx::query(
                "DELETE FROM qa_votes WHERE voter_id = ? AND target_type = ? AND target_id = ?",
            )
            .bind(voter_id as i64)
            .bind(target_type.as_str())
            .bind(target_id)
            .execute(&mut *tx)
            .await?;
            (None, false)
        }
        Some(_) => {
            // Flipping +1 <-> -1 consumes the per-hour flip budget.
            if !check_flip_allowed() {
                return Err(QaError::RateLimited(
                    "You've changed your vote on this item too many times in the last hour. Please wait a bit before switching again."
                        .to_string(),
                ));
            }
            sqlx::query(
                r#"
                UPDATE qa_votes
                SET value = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                WHERE voter_id = ? AND target_type = ? AND target_id = ?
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
        "SELECT COALESCE(SUM(value), 0) FROM qa_votes WHERE target_type = ? AND target_id = ?",
    )
    .bind(target_type.as_str())
    .bind(target_id)
    .fetch_one(&mut *tx)
    .await?;

    match target_type {
        VoteTarget::Question => {
            sqlx::query("UPDATE qa_questions SET vote_score = ? WHERE id = ?")
                .bind(new_score)
                .bind(target_id)
                .execute(&mut *tx)
                .await?;
        }
        VoteTarget::Answer => {
            sqlx::query("UPDATE qa_answers SET vote_score = ? WHERE id = ?")
                .bind(new_score)
                .bind(target_id)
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
