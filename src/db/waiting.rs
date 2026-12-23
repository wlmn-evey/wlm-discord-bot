//! Everything in the tables that is waiting for someone on the team. `crate::waiting` puts it
//! together with what Discord knows, and decides who sees what.

use chrono::{DateTime, Utc};
use sqlx::PgPool;

#[derive(Debug, sqlx::FromRow)]
pub struct OpenChannelFlag {
    pub id: i64,
    pub channel_id: Option<i64>,
    pub raised_by: i64,
    /// `red` or `yellow`.
    pub severity: String,
    pub raised_at: String,
}

/// Flags on a channel that nobody has dealt with. Warnings for a member aren't here: they are a
/// record, and nobody has to do anything about them.
pub async fn open_channel_flags(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<OpenChannelFlag>> {
    sqlx::query_as(
        "SELECT id, channel_id, moderator_id AS raised_by, warning_type AS severity,
                created_at AS raised_at
         FROM warnings
         WHERE guild_id = $1 AND user_id IS NULL AND is_active AND deleted_at IS NULL",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

#[derive(Debug, sqlx::FromRow)]
pub struct PendingAppeal {
    pub id: i64,
    pub case_id: i64,
    pub action: String,
    /// Empty if their data was erased.
    pub appellant_id: Option<i64>,
    /// Who gave the penalty. `0` if that isn't known anymore.
    pub moderator_id: i64,
    pub sent_at: String,
    pub decide_by: String,
}

pub async fn pending_appeals(pool: &PgPool, guild_id: u64) -> sqlx::Result<Vec<PendingAppeal>> {
    sqlx::query_as(
        "SELECT a.id, a.case_id, a.action,
                COALESCE(NULLIF(a.appellant_id, 0), m.target_user_id) AS appellant_id,
                COALESCE(NULLIF(a.original_moderator_id, 0), m.moderator_id, 0) AS moderator_id,
                a.created_at AS sent_at, a.timeout_at AS decide_by
         FROM moderation_appeals a
         LEFT JOIN moderation_logs m ON m.guild_id = a.guild_id AND m.id = a.case_id
         WHERE a.guild_id = $1 AND a.status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

/// Something a member sent in that staff have to look at before others see it.
#[derive(Debug, sqlx::FromRow)]
pub struct PendingPost {
    pub id: i64,
    /// For an answer, the title of its question.
    pub title: String,
    pub author_id: i64,
    /// False if they asked for their name to be left out.
    pub show_author_name: bool,
    pub sent_at: String,
}

pub async fn pending_questions(pool: &PgPool, guild_id: u64) -> sqlx::Result<Vec<PendingPost>> {
    sqlx::query_as(
        "SELECT id, title, author_id, show_author_name, created_at AS sent_at
         FROM qa_questions
         WHERE guild_id = $1 AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

pub async fn pending_answers(pool: &PgPool, guild_id: u64) -> sqlx::Result<Vec<PendingPost>> {
    sqlx::query_as(
        "SELECT a.id, q.title, a.author_id, a.show_author_name, a.created_at AS sent_at
         FROM qa_answers a
         JOIN qa_questions q ON q.id = a.question_id
         WHERE a.guild_id = $1 AND a.status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

pub async fn pending_suggestions(pool: &PgPool, guild_id: u64) -> sqlx::Result<Vec<PendingPost>> {
    sqlx::query_as(
        "SELECT id, title, author_id, show_author_name, created_at AS sent_at
         FROM suggestions
         WHERE guild_id = $1 AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

#[derive(Debug, sqlx::FromRow)]
pub struct PendingRuleChange {
    pub id: i64,
    pub proposed_by: i64,
    /// The rule to change, or nothing for a new one.
    pub rule: Option<String>,
    pub sent_at: DateTime<Utc>,
}

pub async fn pending_automod_suggestions(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<PendingRuleChange>> {
    sqlx::query_as(
        "SELECT p.id, p.proposed_by, r.name AS rule, p.created_at AS sent_at
         FROM automod_rule_proposals p
         LEFT JOIN automod_rules r ON r.id = p.target_rule_id AND r.guild_id = p.guild_id
         WHERE p.guild_id = $1 AND p.status = 'pending'",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

#[derive(Debug, sqlx::FromRow)]
pub struct FailedAnnouncement {
    pub id: i64,
    pub channel_id: i64,
    pub content: String,
    pub scheduled_at: String,
}

pub async fn failed_announcements(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<FailedAnnouncement>> {
    sqlx::query_as(
        "SELECT id, channel_id, content, scheduled_at
         FROM scheduled_messages
         WHERE guild_id = $1 AND failed_at IS NOT NULL",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}

#[derive(Debug, sqlx::FromRow)]
pub struct OpenPrivacyRequest {
    pub id: i64,
    pub request_type: String,
    pub sent_at: String,
}

pub async fn open_privacy_requests(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<Vec<OpenPrivacyRequest>> {
    sqlx::query_as(
        "SELECT id, request_type, created_at AS sent_at
         FROM data_subject_requests
         WHERE guild_id = $1 AND status IN ('pending', 'in_progress')",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await
}
