use chrono::{Duration, Utc};
use sqlx::PgPool;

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
    pool: &PgPool,
    guild_id: u64,
    min_age_hours: i64,
    target_level: i64,
    limit: i64,
) -> QaResult<Vec<QaQuestionRow>> {
    let cutoff = (Utc::now() - Duration::hours(min_age_hours.max(1)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let rows: Vec<QaQuestionRow> = sqlx::query_as(
        r#"
        SELECT
            q.id,
            q.guild_id,
            q.category_id,
            c.name AS category_name,
            q.author_id,
            q.show_author_name,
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
            q.forum_channel_id,
            q.forum_thread_id,
            q.forum_starter_message_id,
            q.created_at,
            q.updated_at
        FROM qa_questions q
        INNER JOIN qa_categories c ON c.id = q.category_id
        WHERE q.guild_id = $1
          AND q.status = 'approved'
          AND q.answer_count = 0
          AND q.escalation_level < $2
          AND COALESCE(q.moderated_at, q.created_at) <= $3
        ORDER BY COALESCE(q.moderated_at, q.created_at) ASC, q.id ASC
        LIMIT $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(target_level)
    .bind(&cutoff)
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

/// Atomically advance a question's `escalation_level` and append an immutable audit row to
/// `qa_escalation_log`.
pub async fn record_escalation(
    pool: &PgPool,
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
        SET escalation_level = $1,
            updated_at = utc_now_iso()
        WHERE id = $2 AND guild_id = $3 AND escalation_level < $1
        "#,
    )
    .bind(level)
    .bind(question_id)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        r#"
        INSERT INTO qa_escalation_log (question_id, guild_id, level, action, detail)
        VALUES ($1, $2, $3, $4, $5)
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
    pool: &PgPool,
    guild_id: u64,
    question_id: i64,
) -> QaResult<Vec<QaEscalationLogRow>> {
    let rows: Vec<QaEscalationLogRow> = sqlx::query_as(
        r#"
        SELECT id, question_id, guild_id, level, action, detail, created_at
        FROM qa_escalation_log
        WHERE guild_id = $1 AND question_id = $2
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(guild_id as i64)
    .bind(question_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Self-accepted answers (`answer.author_id == question.author_id`) are never eligible for
/// accepted-answer XP awards (`QA-02`).
pub fn is_accepted_answer_xp_eligible(question_author_id: i64, answer_author_id: i64) -> bool {
    answer_author_id > 0 && question_author_id != answer_author_id
}

/// Discover all eligible Q&A XP awards that have not yet been granted for `guild_id`.
pub async fn list_xp_candidates(
    pool: &PgPool,
    guild_id: u64,
    cfg: &QaSettingsRow,
) -> QaResult<Vec<XpCandidate>> {
    let mut out = Vec::new();
    if !cfg.xp_awards_enabled {
        return Ok(out);
    }

    // Deduplicate accepted-answer XP strictly per `(guild_id, question_id)` (`target_id = q.id`)
    // and exclude self-accepted answers (`a.author_id <> q.author_id`) (`QA-02`).
    let privacy_scope = crate::db::networks::resolve_privacy_scope_key(pool, guild_id).await?;

    let accepted: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT q.id, a.author_id
        FROM qa_answers a
        INNER JOIN qa_questions q
                ON q.id = a.question_id
               AND q.guild_id = a.guild_id
        WHERE a.guild_id = $1
          AND a.status = 'approved'
          AND a.is_accepted = TRUE
          AND a.author_id > 0
          AND a.author_id <> q.author_id
          AND q.status IN ('approved', 'closed')
          AND NOT EXISTS (
              SELECT 1 FROM qa_xp_awards x
              WHERE x.guild_id = a.guild_id
                AND x.award_kind = 'accepted_answer'
                AND x.target_id = q.id
          )
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions r
              WHERE r.user_id = a.author_id AND r.scope_key = $2
                AND r.restriction_type = 'xp_tracking' AND r.lifted_at IS NULL
          )
        ORDER BY a.id
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(&privacy_scope)
    .fetch_all(pool)
    .await?;

    for (question_id, author_id) in accepted {
        if author_id > 0 {
            out.push(XpCandidate {
                kind: XpAwardKind::AcceptedAnswer,
                target_id: question_id,
                user_id: author_id as u64,
                xp_amount: cfg.xp_accepted_answer,
            });
        }
    }

    let questions: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT q.id, q.author_id
        FROM qa_questions q
        WHERE q.guild_id = $1
          AND q.status IN ('approved', 'closed')
          AND q.vote_score >= $2
          AND q.author_id > 0
          AND NOT EXISTS (
              SELECT 1 FROM qa_xp_awards x
              WHERE x.guild_id = q.guild_id
                AND x.award_kind = 'highly_voted_question'
                AND x.target_id = q.id
          )
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions r
              WHERE r.user_id = q.author_id AND r.scope_key = $3
                AND r.restriction_type = 'xp_tracking' AND r.lifted_at IS NULL
          )
        ORDER BY q.id
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(cfg.highly_voted_question_threshold.max(1))
    .bind(&privacy_scope)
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

    let answers: Vec<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT a.id, a.author_id
        FROM qa_answers a
        INNER JOIN qa_questions q
                ON q.id = a.question_id
               AND q.guild_id = a.guild_id
        WHERE a.guild_id = $1
          AND a.status = 'approved'
          AND q.status IN ('approved', 'closed')
          AND a.vote_score >= $2
          AND a.author_id > 0
          AND NOT EXISTS (
              SELECT 1 FROM qa_xp_awards x
              WHERE x.guild_id = a.guild_id
                AND x.award_kind = 'highly_voted_answer'
                AND x.target_id = a.id
          )
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions r
              WHERE r.user_id = a.author_id AND r.scope_key = $3
                AND r.restriction_type = 'xp_tracking' AND r.lifted_at IS NULL
          )
        ORDER BY a.id
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(cfg.highly_voted_answer_threshold.max(1))
    .bind(&privacy_scope)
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

/// Idempotently record a Q&A XP award and grant the XP in the same PostgreSQL transaction.
pub async fn record_xp_award_and_grant(
    pool: &PgPool,
    guild_id: u64,
    candidate: &XpCandidate,
) -> QaResult<Option<XpAdjustment>> {
    let mut tx = pool.begin().await?;

    if !super::write_allowed(&mut tx, guild_id, candidate.user_id, "xp_tracking").await? {
        return Ok(None);
    }

    // The candidate was discovered before the award transaction. Check the live
    // author, publication, score and reward settings before recreating any user
    // or XP rows. A changed amount can be picked up by the next sweep.
    let eligibility_sql = match candidate.kind {
        XpAwardKind::HighlyVotedQuestion => {
            r#"
            SELECT q.id
            FROM qa_questions q
            JOIN qa_settings s ON s.guild_id = q.guild_id
            WHERE q.guild_id = $1 AND q.id = $2
              AND q.author_id = $3 AND q.author_id > 0
              AND q.status IN ('approved', 'closed')
              AND s.enabled AND s.xp_awards_enabled AND s.xp_highly_voted_question = $4
              AND q.vote_score >= GREATEST(s.highly_voted_question_threshold, 1)
            FOR SHARE OF q, s
        "#
        }
        XpAwardKind::HighlyVotedAnswer => {
            r#"
            SELECT q.id
            FROM qa_questions q
            JOIN qa_answers a ON a.question_id = q.id AND a.guild_id = q.guild_id
            JOIN qa_settings s ON s.guild_id = q.guild_id
            WHERE q.guild_id = $1 AND a.id = $2
              AND a.author_id = $3 AND a.author_id > 0
              AND a.status = 'approved' AND q.status IN ('approved', 'closed')
              AND s.enabled AND s.xp_awards_enabled AND s.xp_highly_voted_answer = $4
              AND a.vote_score >= GREATEST(s.highly_voted_answer_threshold, 1)
            FOR SHARE OF q, a, s
        "#
        }
        XpAwardKind::AcceptedAnswer => {
            r#"
            SELECT q.id
            FROM qa_questions q
            JOIN qa_answers a ON a.question_id = q.id AND a.guild_id = q.guild_id
            JOIN qa_settings s ON s.guild_id = q.guild_id
            WHERE q.guild_id = $1 AND q.id = $2
              AND a.author_id = $3 AND a.author_id > 0
              AND a.status = 'approved' AND q.status IN ('approved', 'closed')
              AND s.enabled AND s.xp_awards_enabled AND s.xp_accepted_answer = $4
              AND a.is_accepted AND a.author_id <> q.author_id
            FOR SHARE OF q, a, s
        "#
        }
    };
    let eligible: Option<i64> = sqlx::query_scalar(eligibility_sql)
        .bind(guild_id as i64)
        .bind(candidate.target_id)
        .bind(candidate.user_id as i64)
        .bind(candidate.xp_amount)
        .fetch_optional(&mut *tx)
        .await?;
    if eligible.is_none() {
        return Ok(None);
    }

    let inserted = sqlx::query(
        r#"
        INSERT INTO qa_xp_awards (guild_id, user_id, award_kind, target_id, xp_amount)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (guild_id, award_kind, target_id) DO NOTHING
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

    sqlx::query(
        "INSERT INTO users (user_id, guild_id) VALUES ($1, $2) ON CONFLICT (user_id, guild_id) DO NOTHING",
    )
    .bind(candidate.user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (old_xp, old_level): (i64, i64) = sqlx::query_as(
        "SELECT xp, level FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(candidate.user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let new_xp = old_xp
        .saturating_add(candidate.xp_amount.max(0))
        .clamp(0, MAX_USER_XP);
    let new_level = level_for_total_xp(new_xp);
    let effective_gain = new_xp - old_xp;
    if effective_gain > 0 {
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let kind_str = candidate.kind.as_str();
        let idem_key = format!("qa:{guild_id}:{kind_str}:{}", candidate.target_id);
        let reason = format!("Community Q&A reward ({kind_str})");
        crate::db::xp_ledger::insert_ledger_entry_in_tx(
            &mut tx,
            guild_id,
            candidate.user_id,
            effective_gain,
            crate::db::xp_ledger::XpSource::System,
            &reason,
            None,
            Some(&idem_key),
            &now_iso,
        )
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE users
        SET xp = $1,
            level = $2,
            updated_at = utc_now_iso()
        WHERE user_id = $3 AND guild_id = $4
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
pub async fn reconcile_counters(pool: &PgPool, guild_id: u64) -> QaResult<(u64, u64)> {
    let q_res = sqlx::query(
        r#"
        UPDATE qa_questions
        SET vote_score = COALESCE(
                (SELECT SUM(v.value)::bigint FROM qa_votes v
                 WHERE v.target_type = 'question' AND v.target_id = qa_questions.id),
                0
            ),
            answer_count = (
                SELECT COUNT(*) FROM qa_answers a
                WHERE a.question_id = qa_questions.id AND a.status = 'approved'
            )
        WHERE guild_id = $1
          AND (
              vote_score != COALESCE(
                  (SELECT SUM(v.value)::bigint FROM qa_votes v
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
            (SELECT SUM(v.value)::bigint FROM qa_votes v
             WHERE v.target_type = 'answer' AND v.target_id = qa_answers.id),
            0
        )
        WHERE guild_id = $1
          AND vote_score != COALESCE(
              (SELECT SUM(v.value)::bigint FROM qa_votes v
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
