mod replies;
pub mod settings;
pub mod threads;

use serde::{Deserialize, Serialize};

use crate::serde_snowflake::{self, parse_snowflake};

pub const SUBJECT_MIN_LEN: usize = 3;
pub const SUBJECT_MAX_LEN: usize = 100;
pub const MESSAGE_MIN_LEN: usize = 5;
pub const MESSAGE_MAX_LEN: usize = 3_000;
pub const REPLY_MAX_LEN: usize = 2_000;
pub const SUMMARY_MAX_LEN: usize = 1_000;
pub const INTERNAL_NOTE_MAX_LEN: usize = 1_500;
pub const WELCOME_MSG_MAX_LEN: usize = 1_000;
pub const SEARCH_QUERY_MAX_LEN: usize = 200;

pub const ASK_MOD_TOPICS: &[(&str, &str)] = &[
    ("question", "General Question"),
    ("rule_clarification", "Rule Clarification"),
    ("role_access", "Role or Channel Access"),
    ("concern", "Private Concern"),
    ("other", "Other"),
];

pub const VALID_AUTO_ARCHIVE_MINUTES: &[i64] = &[60, 1440, 4320, 10080];
pub const SLA_MINUTES_MIN: i32 = 5;
pub const SLA_MINUTES_MAX: i32 = 10_080;
pub const DEFAULT_SLA_MINUTES: i32 = 60;

pub fn is_valid_topic(topic: &str) -> bool {
    ASK_MOD_TOPICS.iter().any(|(k, _)| *k == topic)
}

pub fn topic_label(topic: &str) -> &'static str {
    ASK_MOD_TOPICS
        .iter()
        .find(|(k, _)| *k == topic)
        .map(|(_, label)| *label)
        .unwrap_or("General Question")
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "open" => "Open",
        "claimed" => "Claimed",
        "resolved" => "Resolved",
        "closed" => "Closed",
        _ => "Unknown",
    }
}

pub fn is_active_status(status: &str) -> bool {
    matches!(status, "open" | "claimed")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskModError {
    Validation(String),
    NotFound(String),
    Forbidden(String),
    Conflict(String),
    RateLimited(String),
    Database(String),
}

impl AskModError {
    /// Safe message suitable for surfacing directly to Discord members without leaking raw SQL errors.
    pub fn user_message(&self) -> String {
        match self {
            Self::Validation(m)
            | Self::NotFound(m)
            | Self::Forbidden(m)
            | Self::Conflict(m)
            | Self::RateLimited(m) => m.clone(),
            Self::Database(_) => {
                "Something went wrong while updating Ask a Mod. Please try again in a moment."
                    .to_string()
            }
        }
    }
}

impl std::fmt::Display for AskModError {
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

impl std::error::Error for AskModError {}

impl From<sqlx::Error> for AskModError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type AskModResult<T> = Result<T, AskModError>;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AskModSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub parent_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub staff_alert_channel_id: Option<i64>,
    pub ping_role_ids: String,
    pub max_open_per_user: i64,
    pub cooldown_minutes: i64,
    pub auto_archive_minutes: i64,
    pub welcome_message: Option<String>,
    pub dm_on_close: bool,
    pub sla_reminder_enabled: bool,
    pub sla_minutes: i32,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub sla_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub sla_alert_role_id: Option<i64>,
    pub updated_at: Option<String>,
}

impl AskModSettingsRow {
    pub fn defaults_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            enabled: true,
            parent_channel_id: None,
            staff_alert_channel_id: None,
            ping_role_ids: "[]".to_string(),
            max_open_per_user: 2,
            cooldown_minutes: 5,
            auto_archive_minutes: 4320,
            welcome_message: None,
            dm_on_close: true,
            sla_reminder_enabled: false,
            sla_minutes: DEFAULT_SLA_MINUTES,
            sla_alert_channel_id: None,
            sla_alert_role_id: None,
            updated_at: None,
        }
    }

    /// Safe opt-in defaults for newly joined non-primary guilds until an admin enables Ask a Mod.
    pub fn defaults_for_new_guild(guild_id: u64) -> Self {
        let mut row = Self::defaults_for(guild_id);
        row.enabled = false;
        row
    }

    pub fn parsed_ping_role_ids(&self) -> Vec<u64> {
        let raw: Vec<String> = serde_json::from_str(&self.ping_role_ids).unwrap_or_default();
        let mut out = Vec::with_capacity(raw.len());
        for s in raw {
            if let Ok(nz) = parse_snowflake(&s)
                && !out.contains(&nz.get())
            {
                out.push(nz.get());
            }
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AskModThreadRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub topic: String,
    pub subject: String,
    pub initial_message: String,
    pub status: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub parent_channel_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub thread_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub starter_message_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub staff_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub staff_alert_message_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub claimed_by: Option<i64>,
    pub claimed_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub closed_by: Option<i64>,
    pub closed_at: Option<String>,
    pub close_summary: Option<String>,
    pub internal_note: Option<String>,
    pub message_count: i64,
    pub last_message_at: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub last_message_by: Option<i64>,
    pub last_staff_reply_at: Option<String>,
    pub sla_reminded_at: Option<String>,
    pub sla_delivery_status: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Pure helper determining whether an Ask a Mod thread is currently breaching the guild's
/// unclaimed-thread SLA target at `now`.
pub fn compute_sla_breached(
    row: &AskModThreadRow,
    settings: &AskModSettingsRow,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    if !settings.sla_reminder_enabled
        || row.status != "open"
        || row.claimed_by.is_some()
        || row.author_id <= 0
    {
        return false;
    }
    let Ok(created) = chrono::DateTime::parse_from_rfc3339(&row.created_at) else {
        return false;
    };
    let threshold = chrono::Duration::minutes(i64::from(
        settings.sla_minutes.clamp(SLA_MINUTES_MIN, SLA_MINUTES_MAX),
    ));
    now.signed_duration_since(created.with_timezone(&chrono::Utc)) >= threshold
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskModAttachment {
    pub filename: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AskModMessageRow {
    pub id: i64,
    pub inquiry_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub discord_message_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub author_id: i64,
    pub author_name: String,
    pub is_staff: bool,
    pub via_dashboard: bool,
    pub content: String,
    pub attachments_json: String,
    pub edited_at: Option<String>,
    pub deleted_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AskModCounts {
    pub open: i64,
    pub claimed: i64,
    pub active: i64,
    pub awaiting_staff: i64,
    pub resolved: i64,
    pub closed: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Default)]
pub struct AskModFilter<'a> {
    pub status: Option<&'a str>,
    pub topic: Option<&'a str>,
    pub author_id: Option<u64>,
    pub claimed_by: Option<u64>,
    pub search: Option<&'a str>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone)]
pub struct NewAskModInquiry<'a> {
    pub guild_id: u64,
    pub author_id: u64,
    pub author_name: &'a str,
    pub topic: &'a str,
    pub subject: &'a str,
    pub initial_message: &'a str,
    pub parent_channel_id: u64,
    pub thread_id: u64,
    pub starter_message_id: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct NewAskModMessage<'a> {
    pub inquiry_id: i64,
    pub guild_id: u64,
    pub discord_message_id: Option<u64>,
    pub author_id: u64,
    pub author_name: &'a str,
    pub is_staff: bool,
    pub via_dashboard: bool,
    pub content: &'a str,
    pub attachments: Vec<AskModAttachment>,
}

pub(crate) use replies::ReplyRequest;
pub use replies::prune_reply_requests;
pub use settings::{
    AskModSettingsUpdate, AskModSlaSettingsUpdate, get_settings, update_sla_settings,
    upsert_settings, upsert_settings_with_sla,
};
pub use threads::{
    AwaitingInquiry, check_can_open_inquiry, claim_inquiry, claim_sla_reminder, close_inquiry,
    count_inquiries, create_inquiry, finish_sla_reminder, get_inquiry, get_inquiry_by_thread,
    inquiries_awaiting_staff, is_inquiry_thread, is_latest_message_non_staff, list_inquiries,
    list_messages, list_messages_paged, list_sla_overdue_unclaimed_threads,
    mark_recorded_messages_deleted, record_message, reopen_inquiry, set_staff_alert_message,
    set_starter_message, update_internal_note, update_recorded_message, validate_inquiry_fields,
};
