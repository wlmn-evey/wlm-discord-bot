use sqlx::SqlitePool;

use super::{QaEscalationLogRow, QaQuestionRow, QaResult, QaSettingsRow};
use crate::db::levels::{MAX_USER_XP, XpAdjustment, level_for_total_xp};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XpAwardKind {
    AcceptedAnswer,
    HighlyVotedQuestion,
    HighlyVotedAnswer,
}

impl XpAwardKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AcceptedAnswer => "accepted_answer",
            Self::HighlyVotedQuestion => "highly_voted_question",
            Self::HighlyVotedAnswer => "highly_voted_answer",
        }
    }
}

#[derive(Debug, Clone)]
pub struct XpCandidate {
    pub kind: XpAwardKind,
    pub target_id: i64,
    pub user_id: u64,
    pub xp_amount: i64,
}

/// Find approved unanswered questions older than `min_age_hours` whose `escalation_level < target_level`.
pub async fn find_stale_unanswered_questions(
    pool: &SqlitePool,
    guild_id: u64,
    min_age_hours: i64,
    target_level: i64,
    limit: i64,
) -> QaResult<Vec<QaQuestionRow>> {
    let modifier = format!("-{} hours", min_age_hours.max(1));
    let rows: Vec<QaQuestionRow> = sqlx::query_as(
        r#"
        SELECT
            q.id,
            q.guild_id,
            q.category_id,
            c.name AS category_name,
            q.author_id,
            CAST(q.show_author_name AS BOOLEAN) AS show_author_name,
            q.title,
            q.body,
            q.status,
            q.vote_score,
            q.answer_count,
            q.view_count,
            q.accepted_answer_id,
            q.escalation_level,
            q.moderated_by,
            q.moderated_at,
            q.moderation_reason,
            q.closed_at,
            q.closed_by,
            q.close_reason,
            q.internal_close_note,
            q.mod_alert_channel_id,
            q.mod_alert_message_id,
            q.created_at,
            q.updated_at
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id
        WHERE q.guild_id = ?
          AND q.status = 'approved'
          AND q.answer_count = 0
          AND q.escalation_level < ?
          AND q.created_at <= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', ?)
        ORDER BY q.created_at ASC, q.id ASC
        LIMIT ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(target_level)
    .bind(&modifier)
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

/// Atomically advance a question's `escalation_level` and append an immutable audit row to
/// `qa_escalation_log`.
pub async fn record_escalation(
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
    level: i64,
    action: &str,
    detail_json: &str,
) -> QaResult<bool> {
    let mut tx = pool.begin().await?;

    let updated = sqlx::query(
        r#"
        UPDATE qa_questions
        SET escalation_level = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ? AND escalation_level < ?
        "#,
    )
    .bind(level)
    .bind(question_id)
    .bind(guild_id as i64)
    .bind(level)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        r#"
        INSERT INTO qa_escalation_log (question_id, guild_id, level, action, detail)
        VALUES (?, ?, ?, ?, ?)
        "#,
    )
    .bind(question_id)
    .bind(guild_id as i64)
    .bind(level)
    .bind(action)
    .bind(detail_json)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

pub async fn list_escalation_logs(
    pool: &SqlitePool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<Vec<QaEscalationLogRow>> {
    let rows: Vec<QaEscalationLogRow> = sqlx::query_as(
        r#"
        SELECT id, question_id, guild_id, level, action, detail, created_at
        FROM qa_escalation_log
        WHERE guild_id = ? AND question_id = ?
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Discover all eligible Q&A XP awards that have not yet been granted for `guild_id`.
pub async fn list_xp_candidates(
    pool: &SqlitePool,
    guild_id: u64,
    cfg: &QaSettingsRow,
) -> QaResult<Vec<XpCandidate>> {
    let mut out = Vec::new();
    if !cfg.xp_awards_enabled {
        return Ok(out);
    }

    // 1. Accepted answers not yet awarded.
    let accepted: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT a.id, a.author_id
        FROM qa_answers a
        WHERE a.guild_id = ?
          AND a.status = 'approved'
          AND a.is_accepted = 1
          AND NOT EXISTS (
              SELECT 1 FROM qa_xp_awards x
              WHERE x.guild_id = a.guild_id
                AND x.award_kind = 'accepted_answer'
                AND x.target_id = a.id
          )
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    for (target_id, author_id) in accepted {
        if author_id > 0 {
            out.push(XpCandidate {
                kind: XpAwardKind::AcceptedAnswer,
                target_id,
                user_id: author_id as u64,
                xp_amount: cfg.xp_accepted_answer,
            });
        }
    }

    // 2. Highly-voted approved questions.
    let questions: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT q.id, q.author_id
        FROM qa_questions q
        WHERE q.guild_id = ?
          AND q.status IN ('approved', 'closed')
          AND q.vote_score >= ?
          AND NOT EXISTS (
              SELECT 1 FROM qa_xp_awards x
              WHERE x.guild_id = q.guild_id
                AND x.award_kind = 'highly_voted_question'
                AND x.target_id = q.id
          )
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(cfg.highly_voted_question_threshold.max(1))
    .fetch_all(pool)
    .await?;

    for (target_id, author_id) in questions {
        if author_id > 0 {
            out.push(XpCandidate {
                kind: XpAwardKind::HighlyVotedQuestion,
                target_id,
                user_id: author_id as u64,
                xp_amount: cfg.xp_highly_voted_question,
            });
        }
    }

    // 3. Highly-voted approved answers.
    let answers: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT a.id, a.author_id
        FROM qa_answers a
        WHERE a.guild_id = ?
          AND a.status = 'approved'
          AND a.vote_score >= ?
          AND NOT EXISTS (
              SELECT 1 FROM qa_xp_awards x
              WHERE x.guild_id = a.guild_id
                AND x.award_kind = 'highly_voted_answer'
                AND x.target_id = a.id
          )
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(cfg.highly_voted_answer_threshold.max(1))
    .fetch_all(pool)
    .await?;

    for (target_id, author_id) in answers {
        if author_id > 0 {
            out.push(XpCandidate {
                kind: XpAwardKind::HighlyVotedAnswer,
                target_id,
                user_id: author_id as u64,
                xp_amount: cfg.xp_highly_voted_answer,
            });
        }
    }

    Ok(out)
}

/// Idempotently record a Q&A XP award and grant the XP in the same SQLite transaction.
/// Returns `Ok(Some(XpAdjustment))` when newly granted, or `Ok(None)` if already awarded.
pub async fn record_xp_award_and_grant(
    pool: &SqlitePool,
    guild_id: u64,
    candidate: &XpCandidate,
) -> QaResult<Option<XpAdjustment>> {
    let mut tx = pool.begin().await?;

    let inserted = sqlx::query(
        r#"
        INSERT OR IGNORE INTO qa_xp_awards (guild_id, user_id, award_kind, target_id, xp_amount)
        VALUES (?, ?, ?, ?, ?)
        "#,
    )
    .bind(guild_id as i64)
    .bind(candidate.user_id as i64)
    .bind(candidate.kind.as_str())
    .bind(candidate.target_id)
    .bind(candidate.xp_amount)
    .execute(&mut *tx)
    .await?;

    if inserted.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(None);
    }

    sqlx::query("INSERT OR IGNORE INTO users (user_id, guild_id) VALUES (?, ?)")
        .bind(candidate.user_id as i64)
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    let (old_xp, old_level): (i64, i64) =
        sqlx::query_as("SELECT xp, level FROM users WHERE user_id = ? AND guild_id = ?")
            .bind(candidate.user_id as i64)
            .bind(guild_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    let new_xp = old_xp
        .saturating_add(candidate.xp_amount.max(0))
        .clamp(0, MAX_USER_XP);
    let new_level = level_for_total_xp(new_xp);

    sqlx::query(
        r#"
        UPDATE users
        SET xp = ?,
            level = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND guild_id = ?
        "#,
    )
    .bind(new_xp)
    .bind(new_level)
    .bind(candidate.user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(Some(XpAdjustment {
        old_xp,
        new_xp,
        old_level,
        new_level,
    }))
}

/// Reconcile cached `vote_score` and `answer_count` columns against authoritative rows.
/// Returns `(questions_fixed, answers_fixed)`.
pub async fn reconcile_counters(pool: &SqlitePool, guild_id: u64) -> QaResult<(u64, u64)> {
    let q_res = sqlx::query(
        r#"
        UPDATE qa_questions
        SET vote_score = COALESCE(
                (SELECT SUM(v.value) FROM qa_votes v
                 WHERE v.target_type = 'question' AND v.target_id = qa_questions.id),
                0
            ),
            answer_count = (
                SELECT COUNT(*) FROM qa_answers a
                WHERE a.question_id = qa_questions.id AND a.status = 'approved'
            )
        WHERE guild_id = ?
          AND (
              vote_score != COALESCE(
                  (SELECT SUM(v.value) FROM qa_votes v
                   WHERE v.target_type = 'question' AND v.target_id = qa_questions.id),
                  0
              )
              OR answer_count != (
                  SELECT COUNT(*) FROM qa_answers a
                  WHERE a.question_id = qa_questions.id AND a.status = 'approved'
              )
          )
        "#,
    )
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    let a_res = sqlx::query(
        r#"
        UPDATE qa_answers
        SET vote_score = COALESCE(
            (SELECT SUM(v.value) FROM qa_votes v
             WHERE v.target_type = 'answer' AND v.target_id = qa_answers.id),
            0
        )
        WHERE guild_id = ?
          AND vote_score != COALESCE(
              (SELECT SUM(v.value) FROM qa_votes v
               WHERE v.target_type = 'answer' AND v.target_id = qa_answers.id),
              0
          )
        "#,
    )
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    Ok((q_res.rows_affected(), a_res.rows_affected()))
}
