pub mod items;
pub mod settings;

use serde::{Deserialize, Serialize};

use crate::serde_snowflake;

pub const TITLE_MIN_LEN: usize = 5;
pub const TITLE_MAX_LEN: usize = 150;
pub const BODY_MIN_LEN: usize = 10;
pub const BODY_MAX_LEN: usize = 3_000;
pub const STAFF_RESPONSE_MAX_LEN: usize = 1_500;
pub const INTERNAL_NOTE_MAX_LEN: usize = 1_500;
pub const SEARCH_QUERY_MAX_LEN: usize = 200;

pub const SUGGESTION_CATEGORIES: &[(&str, &str)] = &[
    ("general", "General Server"),
    ("events", "Events & Activities"),
    ("channels", "Channels & Roles"),
    ("bot", "Bot & Features"),
    ("rules", "Community & Rules"),
    ("other", "Other"),
];

pub const SUGGESTION_STATUSES: &[&str] = &[
    "pending",
    "open",
    "under_review",
    "planned",
    "implemented",
    "declined",
    "rejected",
];

pub const PUBLIC_SUGGESTION_STATUSES: &[&str] =
    &["open", "under_review", "planned", "implemented", "declined"];

pub const VOTABLE_SUGGESTION_STATUSES: &[&str] = &["open", "under_review", "planned"];

pub fn is_valid_category(cat: &str) -> bool {
    SUGGESTION_CATEGORIES.iter().any(|(k, _)| *k == cat)
}

pub fn category_label(cat: &str) -> &'static str {
    SUGGESTION_CATEGORIES
        .iter()
        .find(|(k, _)| *k == cat)
        .map(|(_, label)| *label)
        .unwrap_or("General Server")
}

pub fn is_public_status(status: &str) -> bool {
    PUBLIC_SUGGESTION_STATUSES.contains(&status)
}

pub fn is_votable_status(status: &str) -> bool {
    VOTABLE_SUGGESTION_STATUSES.contains(&status)
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "pending" => "Pending Approval",
        "open" => "Open",
        "under_review" => "Under Review",
        "planned" => "Planned",
        "implemented" => "Implemented",
        "declined" => "Declined",
        "rejected" => "Rejected",
        _ => "Unknown",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuggestionError {
    Validation(String),
    NotFound(String),
    Forbidden(String),
    Conflict(String),
    RateLimited(String),
    Database(String),
}

impl SuggestionError {
    /// Safe message suitable for surfacing directly to Discord members without leaking raw SQL errors.
    pub fn user_message(&self) -> String {
        match self {
            Self::Validation(m)
            | Self::NotFound(m)
            | Self::Forbidden(m)
            | Self::Conflict(m)
            | Self::RateLimited(m) => m.clone(),
            Self::Database(_) => {
                "Something went wrong while updating the Suggestion Box. Please try again in a moment."
                    .to_string()
            }
        }
    }
}

impl std::fmt::Display for SuggestionError {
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

impl std::error::Error for SuggestionError {}

impl From<sqlx::Error> for SuggestionError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type SuggestionResult<T> = Result<T, SuggestionError>;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SuggestionSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub enabled: bool,
    pub require_approval: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub board_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_channel_id: Option<i64>,
    pub auto_create_discussion_thread: bool,
    pub allow_anonymous: bool,
    pub suggestions_per_day: i64,
    pub updated_at: Option<String>,
}

impl SuggestionSettingsRow {
    pub fn defaults_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            enabled: true,
            require_approval: true,
            board_channel_id: None,
            mod_alert_channel_id: None,
            auto_create_discussion_thread: false,
            allow_anonymous: true,
            suggestions_per_day: 5,
            updated_at: None,
        }
    }

    /// Safe opt-in defaults for newly joined non-primary guilds until an admin enables Suggestions.
    pub fn defaults_for_new_guild(guild_id: u64) -> Self {
        let mut row = Self::defaults_for(guild_id);
        row.enabled = false;
        row
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SuggestionRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub show_author_name: bool,
    pub category: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub upvotes: i64,
    pub downvotes: i64,
    pub vote_score: i64,
    pub staff_response: Option<String>,
    pub internal_note: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub moderated_by: Option<i64>,
    pub moderated_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub status_updated_by: Option<i64>,
    pub status_updated_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub board_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub board_message_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub board_thread_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_alert_message_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SuggestionCounts {
    pub pending: i64,
    pub open: i64,
    pub under_review: i64,
    pub planned: i64,
    pub implemented: i64,
    pub declined: i64,
    pub rejected: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionSort {
    Newest,
    TopVoted,
    Oldest,
}

impl SuggestionSort {
    pub fn from_str_opt(raw: Option<&str>) -> Self {
        match raw.map(str::trim).unwrap_or("") {
            "top" | "votes" => Self::TopVoted,
            "oldest" => Self::Oldest,
            _ => Self::Newest,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SuggestionFilter<'a> {
    pub status: Option<&'a str>,
    pub public_only: bool,
    pub category: Option<&'a str>,
    pub author_id: Option<u64>,
    pub search: Option<&'a str>,
    pub sort: Option<SuggestionSort>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoteAction {
    Added,
    Switched,
    Removed,
}

#[derive(Debug, Clone)]
pub struct SuggestionVoteOutcome {
    pub suggestion: SuggestionRow,
    pub viewer_vote: Option<i16>,
    pub action: VoteAction,
}

pub use items::{
    cast_vote, clear_board_post, clear_board_thread, count_by_status, delete_suggestion,
    get_suggestion, get_user_vote, list_suggestions, moderate_suggestion, set_author_visibility,
    set_board_post, set_mod_alert_message, submit_suggestion, submit_suggestion_checked,
    update_internal_note, update_suggestion_status,
};
pub use settings::{SuggestionSettingsUpdate, get_settings, upsert_settings};
