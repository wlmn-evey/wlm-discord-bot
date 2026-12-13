pub mod answers_votes;
pub mod questions;
pub mod settings;
pub mod taxonomy;
pub mod workers;

use serde::{Deserialize, Serialize};

use crate::serde_snowflake;

pub const TITLE_MIN_LEN: usize = 5;
pub const TITLE_MAX_LEN: usize = 200;
pub const BODY_MIN_LEN: usize = 10;
pub const BODY_MAX_LEN: usize = 5_000;
pub const DISCORD_MODAL_BODY_MAX_LEN: usize = 4_000;
pub const SEARCH_QUERY_MAX_LEN: usize = 200;
pub const MOD_REASON_MAX_LEN: usize = 500;
pub const CATEGORY_NAME_MAX_LEN: usize = 60;
pub const CATEGORY_DESC_MAX_LEN: usize = 200;
pub const TAG_NAME_MAX_LEN: usize = 40;
pub const MAX_TAGS_PER_QUESTION: usize = 5;
pub const VOTE_FLIPS_PER_HOUR: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QaError {
    Validation(String),
    NotFound(String),
    Forbidden(String),
    Conflict(String),
    RateLimited(String),
    Database(String),
}

impl QaError {
    /// Member-safe error message that hides internal `sqlx::Error` / DB details.
    pub fn user_message(&self) -> String {
        match self {
            Self::Validation(m)
            | Self::NotFound(m)
            | Self::Forbidden(m)
            | Self::Conflict(m)
            | Self::RateLimited(m) => m.clone(),
            Self::Database(_) => {
                "Something went wrong while accessing Q&A data. Please try again in a moment."
                    .to_string()
            }
        }
    }
}

impl std::fmt::Display for QaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m)
            | Self::NotFound(m)
            | Self::Forbidden(m)
            | Self::Conflict(m)
            | Self::RateLimited(m)
            | Self::Database(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for QaError {}

impl From<sqlx::Error> for QaError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type QaResult<T> = Result<T, QaError>;

/// Serialize delayed writes with erasure and consent changes before locking Q&A rows.
/// The originating event or worker snapshot can predate a privacy change.
async fn write_allowed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guild_id: u64,
    user_id: u64,
    feature: &str,
) -> QaResult<bool> {
    if user_id == 0 {
        return Ok(false);
    }
    crate::db::privacy::erasure::lock_member_privacy(tx, user_id).await?;
    let scope = crate::db::networks::resolve_privacy_scope_key_in_tx(tx, guild_id).await?;
    let paused =
        crate::db::privacy::restrictions::is_restricted_in_tx(tx, &scope, user_id, feature)
            .await
            .map_err(|err| QaError::Database(err.to_string()))?;
    Ok(!paused)
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct QaSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub enabled: bool,
    pub public_web_enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub helper_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub helper_role_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub default_forum_channel_id: Option<i64>,
    pub forum_sync_enabled: bool,
    pub forum_auto_archive_on_close: bool,
    pub escalation_enabled: bool,
    pub xp_awards_enabled: bool,
    pub xp_accepted_answer: i64,
    pub xp_highly_voted_question: i64,
    pub xp_highly_voted_answer: i64,
    pub highly_voted_question_threshold: i64,
    pub highly_voted_answer_threshold: i64,
    pub questions_per_day: i64,
    pub answers_per_day: i64,
    pub updated_at: Option<String>,
}

impl QaSettingsRow {
    pub fn defaults_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            enabled: true,
            public_web_enabled: true,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: true,
            forum_auto_archive_on_close: true,
            escalation_enabled: true,
            xp_awards_enabled: false,
            xp_accepted_answer: 25,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 3,
            questions_per_day: 5,
            answers_per_day: 20,
            updated_at: None,
        }
    }

    /// Safe opt-in defaults for newly joined non-primary guilds until an admin configures Q&A.
    pub fn defaults_for_new_guild(guild_id: u64) -> Self {
        let mut row = Self::defaults_for(guild_id);
        row.enabled = false;
        row.public_web_enabled = false;
        row
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct QaCategoryRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub display_order: i64,
    pub enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub forum_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub created_by: i64,
    pub question_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct QaTagRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub name: String,
    pub slug: String,
    pub question_count: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct QaQuestionRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub category_id: i64,
    pub category_name: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub show_author_name: bool,
    pub title: String,
    pub body: String,
    pub status: String,
    pub vote_score: i64,
    pub answer_count: i64,
    pub view_count: i64,
    pub accepted_answer_id: Option<i64>,
    pub escalation_level: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub moderated_by: Option<i64>,
    pub moderated_at: Option<String>,
    pub moderation_reason: Option<String>,
    pub closed_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub closed_by: Option<i64>,
    pub close_reason: Option<String>,
    pub internal_close_note: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_message_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub forum_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub forum_thread_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub forum_starter_message_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct QaAnswerRow {
    pub id: i64,
    pub question_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub show_author_name: bool,
    pub body: String,
    pub status: String,
    pub is_accepted: bool,
    pub vote_score: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub moderated_by: Option<i64>,
    pub moderated_at: Option<String>,
    pub moderation_reason: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_message_id: Option<i64>,
    pub source: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub forum_message_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct QaPendingAnswerRow {
    pub id: i64,
    pub question_id: i64,
    pub question_title: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub show_author_name: bool,
    pub body: String,
    pub status: String,
    pub vote_score: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoteTarget {
    Question,
    Answer,
}

impl VoteTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::Answer => "answer",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QaVoteOutcome {
    /// `Some(1)`, `Some(-1)`, or `None` when the user toggled off their existing vote.
    pub current_vote: Option<i64>,
    pub new_score: i64,
    /// True when the user flipped directly from `+1` to `-1` or `-1` to `+1`.
    pub was_flip: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QaPendingCounts {
    pub pending_questions: i64,
    pub pending_answers: i64,
    pub total_pending: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct QaEscalationLogRow {
    pub id: i64,
    pub question_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub level: i64,
    pub action: String,
    pub detail: String,
    pub created_at: String,
}

pub use answers_votes::{
    QaForumReplyRecord, accept_answer, cast_vote, clear_answer_forum_message,
    clear_answer_forum_message_link_only, delete_answer, delete_forum_reply_by_message, get_answer,
    get_user_vote, list_answers, list_forum_reply_records, list_pending_answers, list_user_answers,
    list_user_votes_for_question, moderate_answer, record_forum_reply, set_answer_attribution,
    set_answer_forum_message, set_answer_mod_alert_message, submit_answer, update_forum_reply_body,
};
pub use questions::{
    PublicQuestionSort, QuestionFilter, ask_question, clear_question_forum_post, close_question,
    count_approved_questions, count_pending_items, edit_question, get_question,
    get_question_by_forum_thread, increment_view_count_if_approved, list_forum_linked_questions,
    list_forum_linked_questions_windowed, list_public_questions, list_questions, moderate_question,
    moderate_question_checked, question_revision_token, search_public_questions, search_questions,
    search_questions_filtered, set_question_attribution, set_question_forum_post,
    set_question_mod_alert_message,
};
pub use settings::{QaSettingsUpdate, get_settings, upsert_settings};
pub use taxonomy::{
    create_category, create_tag, delete_category, delete_tag, get_category, list_categories,
    list_public_categories, list_public_tags, list_tags, list_tags_for_question,
    list_tags_for_questions, resolve_category_by_slug, resolve_tag_by_slug, set_question_tags,
    slugify, update_category,
};
pub use workers::{
    XpAwardKind, XpCandidate, find_stale_unanswered_questions, is_accepted_answer_xp_eligible,
    list_escalation_logs, list_xp_candidates, reconcile_counters, record_escalation,
    record_xp_award_and_grant,
};
