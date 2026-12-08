//! Central append-only Unified Admin Audit Log database module.
//!
//! Stores guild-scoped (`guild_id > 0`) and platform-global Bot Owner (`guild_id = 0`)
//! accountability records in `admin_audit_logs`. Enforces defensive sanitization on all
//! structured JSONB metadata so secrets, tokens, plaintext emails, and private note bodies
//! can never be persisted.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::OnceLock;

use chrono::{Duration, Utc};
use regex::Regex;
use serde::Serialize;
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};
use tracing::warn;

use crate::serde_snowflake::truncate_chars;

pub const AUDIT_CSV_MAX_ROWS: usize = 5_000;
const DETAILS_MAX_BYTES: usize = 8_192;
const DETAILS_MAX_DEPTH: usize = 4;
const DETAILS_MAX_ITEMS: usize = 32;
const DETAILS_STRING_MAX_CHARS: usize = 256;
const SUMMARY_MAX_CHARS: usize = 500;
const ACTION_MAX_CHARS: usize = 80;
const ACTOR_NAME_MAX_CHARS: usize = 128;
const TARGET_LABEL_MAX_CHARS: usize = 200;
const TARGET_ID_MAX_CHARS: usize = 128;

const FORBIDDEN_DETAIL_KEY_SUBSTRINGS: &[&str] = &[
    "secret",
    "token",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "authorization",
    "cookie",
    "webhook",
    "signature",
    "private_key",
    "confirmation_token",
    "challenge_code",
    "note_content",
    "note_body",
    "note_text",
    "comment_body",
    "comment_text",
    "admin_notes",
    "internal_note",
    "raw_body",
    "content",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditCategory {
    Config,
    Roles,
    Xp,
    Privacy,
    Donations,
    Moderation,
    Automod,
    Onboarding,
    Announcements,
    Community,
    Security,
    Owner,
}

impl AuditCategory {
    pub const ALL: &'static [AuditCategory] = &[
        Self::Config,
        Self::Roles,
        Self::Xp,
        Self::Privacy,
        Self::Donations,
        Self::Moderation,
        Self::Automod,
        Self::Onboarding,
        Self::Announcements,
        Self::Community,
        Self::Security,
        Self::Owner,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Roles => "roles",
            Self::Xp => "xp",
            Self::Privacy => "privacy",
            Self::Donations => "donations",
            Self::Moderation => "moderation",
            Self::Automod => "automod",
            Self::Onboarding => "onboarding",
            Self::Announcements => "announcements",
            Self::Community => "community",
            Self::Security => "security",
            Self::Owner => "owner",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Config => "Configuration",
            Self::Roles => "Roles & Permissions",
            Self::Xp => "XP & Levels",
            Self::Privacy => "Privacy & GDPR",
            Self::Donations => "Donations",
            Self::Moderation => "Moderation",
            Self::Automod => "Automod & Safety",
            Self::Onboarding => "Onboarding",
            Self::Announcements => "Announcements",
            Self::Community => "Community",
            Self::Security => "Security",
            Self::Owner => "Bot Owner",
        }
    }
}

impl FromStr for AuditCategory {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "config" => Ok(Self::Config),
            "roles" => Ok(Self::Roles),
            "xp" => Ok(Self::Xp),
            "privacy" => Ok(Self::Privacy),
            "donations" => Ok(Self::Donations),
            "moderation" => Ok(Self::Moderation),
            "automod" => Ok(Self::Automod),
            "onboarding" => Ok(Self::Onboarding),
            "announcements" => Ok(Self::Announcements),
            "community" => Ok(Self::Community),
            "security" => Ok(Self::Security),
            "owner" => Ok(Self::Owner),
            _ => Err("unknown audit category"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSource {
    Dashboard,
    Discord,
    System,
    Api,
}

impl AuditSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Discord => "discord",
            Self::System => "system",
            Self::Api => "api",
        }
    }
}

impl FromStr for AuditSource {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dashboard" => Ok(Self::Dashboard),
            "discord" => Ok(Self::Discord),
            "system" => Ok(Self::System),
            "api" => Ok(Self::Api),
            _ => Err("unknown audit source"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditTargetType {
    Member,
    Role,
    Channel,
    Guild,
    Network,
    Case,
    Appeal,
    Flag,
    Rule,
    Tier,
    Template,
    Dsr,
    DonorLink,
    Question,
    Answer,
    Suggestion,
    Inquiry,
    ScheduledMessage,
    SelfRoleGroup,
    CensusCategory,
    Rampage,
    Session,
    Backup,
    Settings,
}

impl AuditTargetType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::Role => "role",
            Self::Channel => "channel",
            Self::Guild => "guild",
            Self::Network => "network",
            Self::Case => "case",
            Self::Appeal => "appeal",
            Self::Flag => "flag",
            Self::Rule => "rule",
            Self::Tier => "tier",
            Self::Template => "template",
            Self::Dsr => "dsr",
            Self::DonorLink => "donor_link",
            Self::Question => "question",
            Self::Answer => "answer",
            Self::Suggestion => "suggestion",
            Self::Inquiry => "inquiry",
            Self::ScheduledMessage => "scheduled_message",
            Self::SelfRoleGroup => "self_role_group",
            Self::CensusCategory => "census_category",
            Self::Rampage => "rampage",
            Self::Session => "session",
            Self::Backup => "backup",
            Self::Settings => "settings",
        }
    }
}

impl FromStr for AuditTargetType {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "member" => Ok(Self::Member),
            "role" => Ok(Self::Role),
            "channel" => Ok(Self::Channel),
            "guild" => Ok(Self::Guild),
            "network" => Ok(Self::Network),
            "case" => Ok(Self::Case),
            "appeal" => Ok(Self::Appeal),
            "flag" => Ok(Self::Flag),
            "rule" => Ok(Self::Rule),
            "tier" => Ok(Self::Tier),
            "template" => Ok(Self::Template),
            "dsr" => Ok(Self::Dsr),
            "donor_link" => Ok(Self::DonorLink),
            "question" => Ok(Self::Question),
            "answer" => Ok(Self::Answer),
            "suggestion" => Ok(Self::Suggestion),
            "inquiry" => Ok(Self::Inquiry),
            "scheduled_message" => Ok(Self::ScheduledMessage),
            "self_role_group" => Ok(Self::SelfRoleGroup),
            "census_category" => Ok(Self::CensusCategory),
            "rampage" => Ok(Self::Rampage),
            "session" => Ok(Self::Session),
            "backup" => Ok(Self::Backup),
            "settings" => Ok(Self::Settings),
            _ => Err("unknown audit target_type"),
        }
    }
}

/// Fluent builder for an `admin_audit_logs` row (kept decoupled from `api/` and `bot/`).
#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub guild_id: u64,
    pub actor_id: Option<u64>,
    pub actor_name: String,
    pub category: AuditCategory,
    pub action: String,
    pub target_type: Option<AuditTargetType>,
    pub target_id: Option<String>,
    pub target_user_id: Option<u64>,
    pub target_label: String,
    pub summary: String,
    pub details: serde_json::Value,
    pub source: AuditSource,
}

impl AuditEntry {
    pub fn new(
        guild_id: u64,
        category: AuditCategory,
        action: impl Into<String>,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            guild_id,
            actor_id: None,
            actor_name: String::new(),
            category,
            action: action.into(),
            target_type: None,
            target_id: None,
            target_user_id: None,
            target_label: String::new(),
            summary: summary.into(),
            details: serde_json::Value::Object(serde_json::Map::new()),
            source: AuditSource::Dashboard,
        }
    }

    pub fn actor(mut self, id: Option<u64>, name: impl Into<String>) -> Self {
        self.actor_id = id.filter(|&v| v <= i64::MAX as u64);
        self.actor_name = name.into();
        self
    }

    pub fn system_actor(mut self) -> Self {
        self.actor_id = None;
        self.actor_name = "System".to_string();
        self.source = AuditSource::System;
        self
    }

    pub fn target(
        mut self,
        target_type: AuditTargetType,
        target_id: impl ToString,
        label: impl Into<String>,
    ) -> Self {
        self.target_type = Some(target_type);
        let id_str = target_id.to_string();
        self.target_id = if id_str.trim().is_empty() {
            None
        } else {
            Some(id_str)
        };
        self.target_label = label.into();
        self
    }

    pub fn target_member(mut self, user_id: u64, label: impl Into<String>) -> Self {
        self.target_type = Some(AuditTargetType::Member);
        if user_id > 0 && user_id <= i64::MAX as u64 {
            self.target_id = Some(user_id.to_string());
            self.target_user_id = Some(user_id);
        } else {
            self.target_id = None;
            self.target_user_id = None;
        }
        self.target_label = label.into();
        self
    }

    pub fn target_user_ref(mut self, user_id: u64) -> Self {
        self.target_user_id = (user_id > 0 && user_id <= i64::MAX as u64).then_some(user_id);
        self
    }

    pub fn details(mut self, details: serde_json::Value) -> Self {
        self.details = details;
        self
    }

    pub fn source(mut self, source: AuditSource) -> Self {
        self.source = source;
        self
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AdminAuditRow {
    pub id: i64,
    pub guild_id: i64,
    pub actor_id: Option<i64>,
    pub actor_name: String,
    pub category: String,
    pub action: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub target_user_id: Option<i64>,
    pub target_label: String,
    pub summary: String,
    pub details_json: String,
    pub source: String,
    pub created_at: String,
}

impl AdminAuditRow {
    pub fn parsed_details(&self) -> serde_json::Value {
        serde_json::from_str(&self.details_json)
            .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct AdminAuditFilter<'a> {
    pub category: Option<&'a str>,
    pub action: Option<&'a str>,
    pub actor_id: Option<u64>,
    pub target_type: Option<&'a str>,
    pub target_id: Option<&'a str>,
    pub target_user_id: Option<u64>,
    pub source: Option<&'a str>,
    pub search: Option<&'a str>,
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    pub include_global: bool,
    pub before_id: Option<i64>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AdminAuditFacets {
    pub total_all: i64,
    pub last_24h: i64,
    pub distinct_actors_24h: i64,
    pub by_category: BTreeMap<String, i64>,
    pub by_source: BTreeMap<String, i64>,
    pub available_actions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AdminAuditExportRow {
    pub id: i64,
    pub created_at: String,
    pub guild_id: String,
    pub source: String,
    pub category: String,
    pub action: String,
    pub actor_id: Option<String>,
    pub actor_name: String,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub target_user_id: Option<String>,
    pub target_label: String,
    pub summary: String,
    pub details_json: String,
}

fn webhook_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)https?://(?:[\w-]+\.)?discord(?:app)?\.com/api/webhooks/\S+")
            .expect("valid webhook url regex")
    })
}

fn bearer_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bbearer\s+\S+").expect("valid bearer token regex"))
}

fn email_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}")
            .expect("valid email regex")
    })
}

fn strip_control_and_invisible(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            let code = c as u32;
            let is_line_para_sep = matches!(code, 0x2028 | 0x2029);
            let is_zero_width_or_bidi = matches!(
                code,
                0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF
            );
            !c.is_control() && !is_line_para_sep && !is_zero_width_or_bidi
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_forbidden_detail_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    if lower == "masked_email" {
        return false;
    }
    if lower.contains("email") {
        return true;
    }
    FORBIDDEN_DETAIL_KEY_SUBSTRINGS
        .iter()
        .any(|needle| lower.contains(needle))
}

fn scrub_inline_secrets(raw: &str) -> String {
    let cleaned = strip_control_and_invisible(raw);
    let no_webhooks = webhook_url_regex().replace_all(&cleaned, "[REDACTED]");
    let no_bearer = bearer_token_regex().replace_all(&no_webhooks, "[REDACTED]");
    // Always run `email_regex()`: legitimately masked emails from `mask_email()` always
    // contain `*` before `.tld` (e.g. `j***e@e***.com`, `*@a***.co`) and never match
    // `email_regex()`, whereas plaintext emails in nicknames, labels, or `details.masked_email`
    // are always redacted before immutable 365-day audit persistence (`PRIV-15`).
    email_regex()
        .replace_all(&no_bearer, "[REDACTED]")
        .into_owned()
}

fn sanitize_value_recursive(value: serde_json::Value, depth: usize) -> serde_json::Value {
    match value {
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            value
        }
        serde_json::Value::String(s) => {
            let scrubbed = scrub_inline_secrets(&s);
            serde_json::Value::String(truncate_chars(&scrubbed, DETAILS_STRING_MAX_CHARS))
        }
        serde_json::Value::Array(items) => {
            if depth >= DETAILS_MAX_DEPTH {
                return serde_json::Value::String("[truncated]".to_string());
            }
            let sanitized: Vec<serde_json::Value> = items
                .into_iter()
                .take(DETAILS_MAX_ITEMS)
                .map(|item| sanitize_value_recursive(item, depth + 1))
                .collect();
            serde_json::Value::Array(sanitized)
        }
        serde_json::Value::Object(map) => {
            if depth >= DETAILS_MAX_DEPTH {
                return serde_json::Value::String("[truncated]".to_string());
            }
            let mut out = serde_json::Map::new();
            for (k, v) in map.into_iter().take(DETAILS_MAX_ITEMS) {
                let clean_key = truncate_chars(&strip_control_and_invisible(&k), 64);
                if clean_key.is_empty() {
                    continue;
                }
                if is_forbidden_detail_key(&clean_key) {
                    out.insert(
                        clean_key,
                        serde_json::Value::String("[REDACTED]".to_string()),
                    );
                } else {
                    let next = sanitize_value_recursive(v, depth + 1);
                    out.insert(clean_key, next);
                }
            }
            serde_json::Value::Object(out)
        }
    }
}

/// Defensively sanitize structured JSONB metadata before storage:
/// - Coerces non-object roots into `{}`.
/// - Walks up to depth 4 and caps containers at 32 keys/elements.
/// - Redacts forbidden secret/token/note/email keys (preserving legitimately masked `masked_email`).
/// - Scrubs inline webhook URLs, `Bearer` tokens, and unmasked emails across all fields.
/// - Strips control/bidi chars and truncates strings to 256 chars.
/// - Enforces an 8 KiB serialized JSONB ceiling (falling back to `{"_truncated": true}`).
pub fn sanitize_details_json(value: serde_json::Value) -> serde_json::Value {
    let root = match value {
        serde_json::Value::Object(_) => value,
        _ => serde_json::Value::Object(serde_json::Map::new()),
    };
    let sanitized = sanitize_value_recursive(root, 0);
    match serde_json::to_string(&sanitized) {
        Ok(serialized) if serialized.len() <= DETAILS_MAX_BYTES => sanitized,
        _ => serde_json::json!({ "_truncated": true }),
    }
}

struct PreparedEntry {
    guild_id: i64,
    actor_id: Option<i64>,
    actor_name: String,
    category: &'static str,
    action: String,
    target_type: Option<&'static str>,
    target_id: Option<String>,
    target_user_id: Option<i64>,
    target_label: String,
    summary: String,
    details_json: String,
    source: &'static str,
}

fn prepare_entry(entry: AuditEntry) -> PreparedEntry {
    let guild_id = if entry.guild_id <= i64::MAX as u64 {
        entry.guild_id as i64
    } else {
        0
    };
    let actor_id = entry
        .actor_id
        .filter(|&v| v <= i64::MAX as u64)
        .map(|v| v as i64);
    let actor_name = truncate_chars(
        &strip_control_and_invisible(&entry.actor_name),
        ACTOR_NAME_MAX_CHARS,
    );
    let raw_action = strip_control_and_invisible(&entry.action);
    let action = if raw_action.is_empty() {
        "unknown".to_string()
    } else {
        truncate_chars(&raw_action, ACTION_MAX_CHARS)
    };
    let target_id = entry
        .target_id
        .map(|id| truncate_chars(&strip_control_and_invisible(&id), TARGET_ID_MAX_CHARS))
        .filter(|s| !s.is_empty());
    let target_user_id = entry
        .target_user_id
        .filter(|&v| v > 0 && v <= i64::MAX as u64)
        .map(|v| v as i64);
    let target_label = truncate_chars(
        &scrub_inline_secrets(&entry.target_label),
        TARGET_LABEL_MAX_CHARS,
    );
    let summary = truncate_chars(&scrub_inline_secrets(&entry.summary), SUMMARY_MAX_CHARS);
    let sanitized_details = sanitize_details_json(entry.details);
    let details_json =
        serde_json::to_string(&sanitized_details).unwrap_or_else(|_| "{}".to_string());

    PreparedEntry {
        guild_id,
        actor_id,
        actor_name,
        category: entry.category.as_str(),
        action,
        target_type: entry.target_type.map(AuditTargetType::as_str),
        target_id,
        target_user_id,
        target_label,
        summary,
        details_json,
        source: entry.source.as_str(),
    }
}

const INSERT_SQL: &str = r#"
INSERT INTO admin_audit_logs (
    guild_id, actor_id, actor_name, category, action,
    target_type, target_id, target_user_id, target_label,
    summary, details, source
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb, $12)
RETURNING id
"#;

/// Fail-closed insert into `admin_audit_logs` (returns `Err` on DB failure).
/// Use for compliance-critical operations such as streaming verified DSR exports.
pub async fn record_strict(pool: &PgPool, entry: AuditEntry) -> sqlx::Result<i64> {
    let p = prepare_entry(entry);
    let (id,): (i64,) = sqlx::query_as(INSERT_SQL)
        .bind(p.guild_id)
        .bind(p.actor_id)
        .bind(&p.actor_name)
        .bind(p.category)
        .bind(&p.action)
        .bind(p.target_type)
        .bind(&p.target_id)
        .bind(p.target_user_id)
        .bind(&p.target_label)
        .bind(&p.summary)
        .bind(&p.details_json)
        .bind(p.source)
        .fetch_one(pool)
        .await?;
    Ok(id)
}

/// Atomic transactional insert into `admin_audit_logs` inside an existing PostgreSQL transaction.
pub async fn record_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    entry: AuditEntry,
) -> sqlx::Result<i64> {
    let p = prepare_entry(entry);
    let (id,): (i64,) = sqlx::query_as(INSERT_SQL)
        .bind(p.guild_id)
        .bind(p.actor_id)
        .bind(&p.actor_name)
        .bind(p.category)
        .bind(&p.action)
        .bind(p.target_type)
        .bind(&p.target_id)
        .bind(p.target_user_id)
        .bind(&p.target_label)
        .bind(&p.summary)
        .bind(&p.details_json)
        .bind(p.source)
        .fetch_one(&mut **tx)
        .await?;
    Ok(id)
}

/// Best-effort non-failing insert into `admin_audit_logs`.
/// Logs a warning on DB error and never aborts an already-committed Discord or DB mutation.
pub async fn record(pool: &PgPool, entry: AuditEntry) -> Option<i64> {
    let guild_id = entry.guild_id;
    let action = entry.action.clone();
    match record_strict(pool, entry).await {
        Ok(id) => Some(id),
        Err(err) => {
            warn!(
                guild_id,
                action = %action,
                error = %err,
                "Failed to write unified admin audit log entry"
            );
            None
        }
    }
}

struct CleanAuditFilter<'a> {
    guild_id: i64,
    include_global: bool,
    category: Option<&'a str>,
    action: Option<&'a str>,
    actor_id: Option<i64>,
    target_type: Option<&'a str>,
    target_id: Option<&'a str>,
    target_user_id: Option<i64>,
    source: Option<&'a str>,
    search_escaped: Option<String>,
    from: Option<&'a str>,
    to: Option<&'a str>,
    before_id: Option<i64>,
}

impl<'a> CleanAuditFilter<'a> {
    fn from_filter(guild_id: u64, filter: &'a AdminAuditFilter<'a>) -> Self {
        Self {
            guild_id: guild_id as i64,
            include_global: filter.include_global,
            category: filter.category.map(str::trim).filter(|s| !s.is_empty()),
            action: filter.action.map(str::trim).filter(|s| !s.is_empty()),
            actor_id: filter.actor_id.map(|id| id as i64),
            target_type: filter.target_type.map(str::trim).filter(|s| !s.is_empty()),
            target_id: filter.target_id.map(str::trim).filter(|s| !s.is_empty()),
            target_user_id: filter.target_user_id.map(|id| id as i64),
            source: filter.source.map(str::trim).filter(|s| !s.is_empty()),
            search_escaped: filter
                .search
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(crate::db::escape_like_pattern),
            from: filter.from.map(str::trim).filter(|s| !s.is_empty()),
            to: filter.to.map(str::trim).filter(|s| !s.is_empty()),
            before_id: filter.before_id,
        }
    }
}

fn push_audit_filter_predicates(
    qb: &mut QueryBuilder<Postgres>,
    f: &CleanAuditFilter<'_>,
    include_before_id: bool,
) {
    if f.include_global && f.guild_id != 0 {
        qb.push(" WHERE guild_id IN (")
            .push_bind(f.guild_id)
            .push(", 0)");
    } else {
        qb.push(" WHERE guild_id = ").push_bind(f.guild_id);
    }

    if let Some(cat) = f.category {
        qb.push(" AND category = ").push_bind(cat.to_string());
    }
    if let Some(act) = f.action {
        qb.push(" AND action = ").push_bind(act.to_string());
    }
    if let Some(aid) = f.actor_id {
        qb.push(" AND actor_id = ").push_bind(aid);
    }
    if let Some(tt) = f.target_type {
        qb.push(" AND target_type = ").push_bind(tt.to_string());
    }
    if let Some(tid) = f.target_id {
        qb.push(" AND target_id = ").push_bind(tid.to_string());
    }
    if let Some(tuid) = f.target_user_id {
        qb.push(" AND target_user_id = ").push_bind(tuid);
    }
    if let Some(src) = f.source {
        qb.push(" AND source = ").push_bind(src.to_string());
    }
    if let Some(ref s) = f.search_escaped {
        qb.push(" AND (LOWER(summary) LIKE '%' || LOWER(")
            .push_bind(s.clone())
            .push(r") || '%' ESCAPE '\' OR LOWER(action) LIKE '%' || LOWER(")
            .push_bind(s.clone())
            .push(r") || '%' ESCAPE '\' OR LOWER(actor_name) LIKE '%' || LOWER(")
            .push_bind(s.clone())
            .push(r") || '%' ESCAPE '\' OR LOWER(target_label) LIKE '%' || LOWER(")
            .push_bind(s.clone())
            .push(r") || '%' ESCAPE '\' OR LOWER(COALESCE(target_id, '')) LIKE '%' || LOWER(")
            .push_bind(s.clone())
            .push(r") || '%' ESCAPE '\' OR LOWER(details::text) LIKE '%' || LOWER(")
            .push_bind(s.clone())
            .push(r") || '%' ESCAPE '\')");
    }
    if let Some(from) = f.from {
        qb.push(" AND created_at >= ").push_bind(from.to_string());
    }
    if let Some(to) = f.to {
        qb.push(" AND created_at <= ").push_bind(to.to_string());
    }
    if include_before_id && let Some(before_id) = f.before_id {
        qb.push(" AND id < ").push_bind(before_id);
    }
}

/// Query filtered `admin_audit_logs` rows with total matching count (independent of pagination).
/// Uses dynamic `sqlx::QueryBuilder` so PostgreSQL keeps specialized composite/partial B-tree
/// indexes active instead of falling back to generic-plan `($N IS NULL OR ...)` scans.
/// Returns `(rows, total_count, has_more)`.
pub async fn list_filtered(
    pool: &PgPool,
    guild_id: u64,
    filter: &AdminAuditFilter<'_>,
) -> sqlx::Result<(Vec<AdminAuditRow>, i64, bool)> {
    let clean = CleanAuditFilter::from_filter(guild_id, filter);
    let limit = filter.limit.clamp(1, 200);
    let offset = if filter.before_id.is_some() {
        0
    } else {
        filter.offset.max(0)
    };
    let fetch_limit = limit + 1;

    let mut count_qb = QueryBuilder::<Postgres>::new("SELECT COUNT(*) FROM admin_audit_logs");
    push_audit_filter_predicates(&mut count_qb, &clean, false);
    let (total_count,): (i64,) = count_qb.build_query_as().fetch_one(pool).await?;

    if total_count == 0 {
        return Ok((Vec::new(), 0, false));
    }

    let mut rows_qb = QueryBuilder::<Postgres>::new(
        "SELECT id, guild_id, actor_id, actor_name, category, action, \
         target_type, target_id, target_user_id, target_label, \
         summary, details::text AS details_json, source, created_at \
         FROM admin_audit_logs",
    );
    push_audit_filter_predicates(&mut rows_qb, &clean, true);
    rows_qb
        .push(" ORDER BY created_at DESC, id DESC LIMIT ")
        .push_bind(fetch_limit)
        .push(" OFFSET ")
        .push_bind(offset);

    let mut rows: Vec<AdminAuditRow> = rows_qb.build_query_as().fetch_all(pool).await?;

    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }

    Ok((rows, total_count, has_more))
}

/// Fetch filtered rows for CSV export up to `max_rows` (returns `(rows, truncated)`).
pub async fn list_for_export(
    pool: &PgPool,
    guild_id: u64,
    filter: &AdminAuditFilter<'_>,
    max_rows: usize,
) -> sqlx::Result<(Vec<AdminAuditRow>, bool)> {
    let clean = CleanAuditFilter::from_filter(guild_id, filter);
    let capped = max_rows.clamp(1, AUDIT_CSV_MAX_ROWS);
    let fetch_limit = (capped + 1) as i64;

    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT id, guild_id, actor_id, actor_name, category, action, \
         target_type, target_id, target_user_id, target_label, \
         summary, details::text AS details_json, source, created_at \
         FROM admin_audit_logs",
    );
    push_audit_filter_predicates(&mut qb, &clean, false);
    qb.push(" ORDER BY created_at DESC, id DESC LIMIT ")
        .push_bind(fetch_limit);

    let mut rows: Vec<AdminAuditRow> = qb.build_query_as().fetch_all(pool).await?;

    let truncated = rows.len() > capped;
    if truncated {
        rows.truncate(capped);
    }

    Ok((rows, truncated))
}

/// Fetch a single audit row strictly scoped to `guild_id` (plus `guild_id = 0` when `allow_global`).
pub async fn get_by_id(
    pool: &PgPool,
    guild_id: u64,
    id: i64,
    allow_global: bool,
) -> sqlx::Result<Option<AdminAuditRow>> {
    sqlx::query_as(
        r#"
        SELECT
            id, guild_id, actor_id, actor_name, category, action,
            target_type, target_id, target_user_id, target_label,
            summary, details::text AS details_json, source, created_at
        FROM admin_audit_logs
        WHERE id = $1
          AND (guild_id = $2 OR ($3 AND guild_id = 0))
        "#,
    )
    .bind(id)
    .bind(guild_id as i64)
    .bind(allow_global)
    .fetch_optional(pool)
    .await
}

/// Compute dashboard summary counters and facet lists for `guild_id` (and optionally `guild_id = 0`)
/// in a single materialized CTE scan instead of four separate full-guild table scans.
pub async fn get_facets_and_summary(
    pool: &PgPool,
    guild_id: u64,
    include_global: bool,
) -> sqlx::Result<AdminAuditFacets> {
    let cutoff_24h = (Utc::now() - Duration::hours(24))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let mut qb = QueryBuilder::<Postgres>::new(
        "WITH scoped AS MATERIALIZED ( \
             SELECT actor_id, category, source, action, created_at \
             FROM admin_audit_logs \
             WHERE ",
    );
    if include_global && guild_id != 0 {
        qb.push("guild_id IN (")
            .push_bind(guild_id as i64)
            .push(", 0)");
    } else {
        qb.push("guild_id = ").push_bind(guild_id as i64);
    }
    qb.push(
        "), summary AS ( \
             SELECT \
                 COUNT(*)::bigint AS total_all, \
                 COUNT(*) FILTER (WHERE created_at >= ",
    );
    qb.push_bind(cutoff_24h.clone());
    qb.push(
        ")::bigint AS last_24h, \
                 COUNT(DISTINCT actor_id) FILTER (WHERE created_at >= ",
    );
    qb.push_bind(cutoff_24h);
    qb.push(
        " AND actor_id IS NOT NULL)::bigint AS distinct_actors_24h \
             FROM scoped \
         ), cats AS ( \
             SELECT category, COUNT(*)::bigint AS cnt \
             FROM scoped \
             GROUP BY category \
         ), srcs AS ( \
             SELECT source, COUNT(*)::bigint AS cnt \
             FROM scoped \
             GROUP BY source \
         ), acts AS ( \
             SELECT DISTINCT action \
             FROM scoped \
         ) \
         SELECT \
             s.total_all, \
             s.last_24h, \
             s.distinct_actors_24h, \
             COALESCE((SELECT jsonb_object_agg(category, cnt) FROM cats), '{}'::jsonb)::text, \
             COALESCE((SELECT jsonb_object_agg(source, cnt) FROM srcs), '{}'::jsonb)::text, \
             COALESCE((SELECT array_agg(action ORDER BY action ASC) FROM acts), ARRAY[]::text[]) \
         FROM summary s",
    );

    let (
        total_all,
        last_24h,
        distinct_actors_24h,
        by_category_json,
        by_source_json,
        available_actions,
    ): (i64, i64, i64, String, String, Vec<String>) = qb.build_query_as().fetch_one(pool).await?;

    let by_category: BTreeMap<String, i64> =
        serde_json::from_str(&by_category_json).unwrap_or_default();
    let by_source: BTreeMap<String, i64> =
        serde_json::from_str(&by_source_json).unwrap_or_default();

    Ok(AdminAuditFacets {
        total_all,
        last_24h,
        distinct_actors_24h,
        by_category,
        by_source,
        available_actions,
    })
}

fn escape_csv_cell(raw: &str) -> String {
    let starts_ctrl = raw
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '\t' | '\r' | '\n'));
    let starts_formula = raw
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '|'));
    let guarded = if starts_ctrl || starts_formula {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let escaped = guarded.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

fn escape_csv_snowflake_cell(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 15 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return format!("\"'{trimmed}\"");
    }
    escape_csv_cell(raw)
}

/// Render audit log rows into a UTF-8 BOM, spreadsheet-safe CSV with formula neutralization
/// and quote-prefixed Discord snowflakes to prevent Excel floating-point rounding.
pub fn render_audit_csv(rows: &[AdminAuditExportRow]) -> String {
    let mut out = String::from(
        "\u{FEFF}id,created_at,guild_id,source,category,action,actor_id,actor_name,target_type,target_id,target_user_id,target_label,summary,details\r\n",
    );
    for row in rows.iter().take(AUDIT_CSV_MAX_ROWS) {
        let cols = [
            escape_csv_cell(&row.id.to_string()),
            escape_csv_cell(&row.created_at),
            escape_csv_snowflake_cell(&row.guild_id),
            escape_csv_cell(&row.source),
            escape_csv_cell(&row.category),
            escape_csv_cell(&row.action),
            escape_csv_snowflake_cell(row.actor_id.as_deref().unwrap_or("")),
            escape_csv_cell(&row.actor_name),
            escape_csv_cell(row.target_type.as_deref().unwrap_or("")),
            escape_csv_snowflake_cell(row.target_id.as_deref().unwrap_or("")),
            escape_csv_snowflake_cell(row.target_user_id.as_deref().unwrap_or("")),
            escape_csv_cell(&row.target_label),
            escape_csv_cell(&row.summary),
            escape_csv_cell(&row.details_json),
        ];
        out.push_str(&cols.join(","));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn sanitize_details_json_redacts_forbidden_keys_and_preserves_masked_email() {
        let input = json!({
            "client_secret": "s3cr3t",
            "api_token": "tok_123",
            "confirmation_token": "confirm_abc",
            "password": "pw",
            "api_key": "k_999",
            "admin_notes": "private internal note",
            "note_content": "secret staff note",
            "donor_email": "alice@example.com",
            "masked_email": "a***e@e***.com",
            "safe_count": 42,
            "nested": {
                "authorization": "Bearer supersecret",
                "webhook_url": "https://discord.com/api/webhooks/1234/abcd",
                "ok": true
            }
        });

        let out = sanitize_details_json(input);
        assert_eq!(out["client_secret"], "[REDACTED]");
        assert_eq!(out["api_token"], "[REDACTED]");
        assert_eq!(out["confirmation_token"], "[REDACTED]");
        assert_eq!(out["password"], "[REDACTED]");
        assert_eq!(out["api_key"], "[REDACTED]");
        assert_eq!(out["admin_notes"], "[REDACTED]");
        assert_eq!(out["note_content"], "[REDACTED]");
        assert_eq!(out["donor_email"], "[REDACTED]");
        assert_eq!(out["masked_email"], "a***e@e***.com");
        assert_eq!(out["safe_count"], 42);
        assert_eq!(out["nested"]["authorization"], "[REDACTED]");
        assert_eq!(out["nested"]["webhook_url"], "[REDACTED]");
        assert_eq!(out["nested"]["ok"], true);
    }

    #[test]
    fn sanitize_details_json_scrubs_inline_secrets_caps_depth_size_and_control_chars() {
        let input = json!({
            "msg": "Posted to https://discord.com/api/webhooks/999/secretToken123 by bob@company.org",
            "auth_header": "Header Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig here",
            "ctrl": "hello\u{0000}\u{0007}\u{202E}\nworld",
            "deep": { "l1": { "l2": { "l3": { "l4": { "too_deep": 1 } } } } },
            "long_text": "x".repeat(400),
            "many": (0..50).collect::<Vec<i32>>()
        });

        let out = sanitize_details_json(input);
        let msg = out["msg"].as_str().unwrap();
        assert!(!msg.contains("webhooks/999"));
        assert!(!msg.contains("bob@company.org"));
        assert!(msg.contains("[REDACTED]"));

        let auth = out["auth_header"].as_str().unwrap();
        assert!(!auth.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(auth.contains("[REDACTED]"));

        assert_eq!(out["ctrl"], "helloworld");
        assert_eq!(out["deep"]["l1"]["l2"]["l3"], "[truncated]");
        assert!(out["long_text"].as_str().unwrap().chars().count() <= 256);
        assert_eq!(out["many"].as_array().unwrap().len(), 32);

        // Non-object root is coerced to `{}`.
        assert_eq!(sanitize_details_json(json!(["a", "b"])), json!({}));

        // Oversized object falls back to `{"_truncated": true}`.
        let mut huge = serde_json::Map::new();
        for i in 0..32 {
            let mut sub = serde_json::Map::new();
            for j in 0..32 {
                sub.insert(format!("k{j}"), json!("a".repeat(200)));
            }
            huge.insert(format!("b{i}"), serde_json::Value::Object(sub));
        }
        assert_eq!(
            sanitize_details_json(serde_json::Value::Object(huge)),
            json!({ "_truncated": true })
        );
    }

    #[test]
    fn render_audit_csv_adds_bom_neutralizes_formulas_and_quotes_snowflakes() {
        let rows = vec![
            AdminAuditExportRow {
                id: 1,
                created_at: "2026-12-07T12:00:00Z".to_string(),
                guild_id: "1382491029384756289".to_string(),
                source: "dashboard".to_string(),
                category: "config".to_string(),
                action: "config.settings_updated".to_string(),
                actor_id: Some("100000000000000001".to_string()),
                actor_name: "=CMD|' /C calc'!A0".to_string(),
                target_type: Some("member".to_string()),
                target_id: Some("200000000000000002".to_string()),
                target_user_id: Some("200000000000000002".to_string()),
                target_label: "+evil\n\"quoted\"".to_string(),
                summary: "\t-2+3|@SUM(A1:A2)".to_string(),
                details_json: "{\"k\":\"v\"}".to_string(),
            },
            AdminAuditExportRow {
                id: 2,
                created_at: "2026-12-07T12:01:00Z".to_string(),
                guild_id: "0".to_string(),
                source: "system".to_string(),
                category: "owner".to_string(),
                action: "owner.bot_shutdown".to_string(),
                actor_id: None,
                actor_name: "@formula".to_string(),
                target_type: Some("guild".to_string()),
                target_id: Some("42".to_string()),
                target_user_id: None,
                target_label: "|pipe".to_string(),
                summary: "\r\nleading_crlf".to_string(),
                details_json: "{}".to_string(),
            },
        ];

        let csv = render_audit_csv(&rows);
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.contains("\"'1382491029384756289\""));
        assert!(csv.contains("\"'100000000000000001\""));
        assert!(csv.contains("\"'200000000000000002\""));
        assert!(csv.contains("\"'=CMD|' /C calc'!A0\""));
        assert!(csv.contains("\"'+evil\n\"\"quoted\"\"\""));
        assert!(csv.contains("\"'\t-2+3|@SUM(A1:A2)\""));
        assert!(csv.contains("\"'@formula\""));
        assert!(csv.contains("\"'|pipe\""));
        assert!(csv.contains("\"'\r\nleading_crlf\""));
        // Short numeric IDs are not snowflake-prefixed.
        assert!(csv.contains(",\"42\","));
    }

    #[test]
    fn priv15_redacts_plaintext_emails_in_target_label_and_masked_email_while_preserving_real_masks()
     {
        // Plaintext emails in `target_label` (e.g. a Discord nickname) and `details.masked_email`
        // must always be redacted, while genuine `mask_email()` outputs pass through untouched.
        let genuine_masks = [
            crate::db::donations::mask_email("a@example.com"),
            crate::db::donations::mask_email("ab@sub.example.co.uk"),
            crate::db::donations::mask_email("alice.donor@example.org"),
        ];
        for masked in &genuine_masks {
            let entry = AuditEntry::new(1, AuditCategory::Donations, "donations.link", "Linked")
                .target(AuditTargetType::DonorLink, 10, masked.clone())
                .details(json!({ "masked_email": masked }));
            let prepared = prepare_entry(entry);
            assert_eq!(prepared.target_label, *masked);
            assert!(prepared.details_json.contains(masked));
        }

        let leaked = AuditEntry::new(
            1,
            AuditCategory::Roles,
            "roles.member_updated",
            "Updated roles for alice.personal@example.com",
        )
        .target(
            AuditTargetType::Member,
            42,
            "alice.personal@example.com (Nickname)",
        )
        .details(json!({ "masked_email": "bob.plaintext@company.org" }));
        let prepared = prepare_entry(leaked);
        assert!(!prepared.target_label.contains("alice.personal@example.com"));
        assert!(prepared.target_label.contains("[REDACTED]"));
        assert!(!prepared.summary.contains("alice.personal@example.com"));
        assert!(!prepared.details_json.contains("bob.plaintext@company.org"));
        assert!(prepared.details_json.contains("[REDACTED]"));
    }
}
