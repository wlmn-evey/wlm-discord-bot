use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::db::privacy::sanitize_control_chars;
use crate::serde_snowflake;

pub const SCHEDULED_CONTENT_MAX_LEN: usize = 2_000;
pub const MIN_LEAD_SECONDS: i64 = 60;
pub const MAX_LEAD_DAYS: i64 = 365;
pub const DEFAULT_BIRTHDAY_TEMPLATE: &str =
    "🎂 Happy Birthday to {mentions}! Wishing you a wonderful day!";
pub const BIRTHDAY_TEMPLATE_MAX_LEN: usize = 500;
pub const FAILURE_REASON_MAX_LEN: usize = 500;
/// Maximum number of transient Discord rejections (HTTP 429/408/5xx) before a scheduled
/// announcement transitions permanently to `failed` instead of retrying forever.
pub const MAX_SCHEDULED_TRANSIENT_RETRIES: i32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledRetryOutcome {
    ScheduledRetry {
        retry_count: i32,
        next_retry_at: String,
    },
    ExhaustedAndFailed,
    NotPending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnnouncementError {
    Validation(String),
    NotFound(String),
    Conflict(String),
    Database(String),
}

impl std::fmt::Display for AnnouncementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) | Self::NotFound(m) | Self::Conflict(m) | Self::Database(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for AnnouncementError {}

impl From<sqlx::Error> for AnnouncementError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type AnnouncementResult<T> = Result<T, AnnouncementError>;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ScheduledMessageRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub channel_id: i64,
    pub content: String,
    pub mention_mode: String,
    pub scheduled_at: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub created_by: i64,
    pub posted_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub posted_message_id: Option<i64>,
    pub failed_at: Option<String>,
    pub failure_reason: Option<String>,
    pub claimed_at: Option<String>,
    pub retry_count: i32,
    pub next_retry_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl ScheduledMessageRow {
    pub fn status(&self) -> &'static str {
        if self.posted_at.is_some() {
            "posted"
        } else if self.failed_at.is_some() {
            "failed"
        } else if self.claimed_at.is_some() {
            "sending"
        } else {
            "pending"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ProfileBirthdaySettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub scheduled_announcements_enabled: bool,
    pub birthday_announcements_enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub birthday_channel_id: Option<i64>,
    pub guild_timezone: String,
    pub birthday_announce_hour: i64,
    pub birthday_message_template: String,
    pub updated_at: String,
}

impl ProfileBirthdaySettingsRow {
    pub fn defaults_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            scheduled_announcements_enabled: true,
            birthday_announcements_enabled: false,
            birthday_channel_id: None,
            guild_timezone: "UTC".to_string(),
            birthday_announce_hour: 9,
            birthday_message_template: DEFAULT_BIRTHDAY_TEMPLATE.to_string(),
            updated_at: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        }
    }
}

/// Local calendar date & wall-clock time resolved via PostgreSQL's built-in IANA tzdb.
#[derive(Debug, Clone)]
pub struct LocalWallClock {
    pub timezone: String,
    pub date: NaiveDate,
    pub hour: i32,
    pub minute: i32,
}

/// Resolve `utc_now` into `(date, hour, minute)` for an IANA timezone using PostgreSQL `AT TIME ZONE`.
/// Falls back to `UTC` ONLY if the stored timezone name is genuinely invalid (`Validation`);
/// propagates transient database errors so callers abort instead of firing on the wrong UTC clock.
pub async fn resolve_local_wall_clock(
    pool: &PgPool,
    timezone: &str,
    utc_now: DateTime<Utc>,
) -> AnnouncementResult<LocalWallClock> {
    let valid_tz = match validate_iana_timezone_db(pool, timezone).await {
        Ok(canonical) => canonical,
        Err(AnnouncementError::Validation(_)) => "UTC".to_string(),
        Err(err) => return Err(err),
    };
    let (date, hour, minute): (NaiveDate, i32, i32) = sqlx::query_as(
        r#"
        SELECT
            (timezone($1, $2))::date,
            EXTRACT(HOUR FROM timezone($1, $2))::int,
            EXTRACT(MINUTE FROM timezone($1, $2))::int
        "#,
    )
    .bind(&valid_tz)
    .bind(utc_now)
    .fetch_one(pool)
    .await?;

    Ok(LocalWallClock {
        timezone: valid_tz,
        date,
        hour,
        minute,
    })
}

#[derive(Debug, Clone)]
pub struct UpdateProfileBirthdaySettings {
    pub scheduled_announcements_enabled: bool,
    pub birthday_announcements_enabled: bool,
    pub birthday_channel_id: Option<u64>,
    pub guild_timezone: String,
    pub birthday_announce_hour: i64,
    pub birthday_message_template: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduledStatusFilter {
    All,
    Pending,
    Posted,
    Failed,
}

impl ScheduledStatusFilter {
    pub fn from_raw(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("pending") => Self::Pending,
            Some("posted") => Self::Posted,
            Some("failed") => Self::Failed,
            _ => Self::All,
        }
    }
}

pub fn normalize_mention_mode(raw: Option<&str>) -> AnnouncementResult<&'static str> {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        None | Some("") | Some("none") => Ok("none"),
        Some("users_roles") => Ok("users_roles"),
        Some("everyone") => Ok("everyone"),
        Some(_) => Err(AnnouncementError::Validation(
            "mention_mode must be 'none', 'users_roles', or 'everyone'.".to_string(),
        )),
    }
}

pub fn validate_scheduled_content(raw: &str) -> AnnouncementResult<String> {
    let clean = sanitize_control_chars(raw);
    if clean.is_empty() {
        return Err(AnnouncementError::Validation(
            "Announcement content cannot be empty.".to_string(),
        ));
    }
    if clean.chars().count() > SCHEDULED_CONTENT_MAX_LEN {
        return Err(AnnouncementError::Validation(format!(
            "Announcement content cannot exceed {SCHEDULED_CONTENT_MAX_LEN} characters."
        )));
    }
    Ok(clean)
}

pub fn validate_scheduled_at(raw: &str, now: DateTime<Utc>) -> AnnouncementResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AnnouncementError::Validation(
            "scheduled_at is required (ISO 8601 / RFC 3339 timestamp).".to_string(),
        ));
    }
    let parsed = DateTime::parse_from_rfc3339(trimmed).map_err(|_| {
        AnnouncementError::Validation(
            "scheduled_at must be a valid ISO 8601 timestamp (e.g. 2026-12-05T15:00:00Z)."
                .to_string(),
        )
    })?;
    let utc = parsed.with_timezone(&Utc);
    let min_time = now + Duration::seconds(MIN_LEAD_SECONDS);
    if utc < min_time {
        return Err(AnnouncementError::Validation(
            "Announcements must be scheduled at least 1 minute in the future.".to_string(),
        ));
    }
    let max_time = now + Duration::days(MAX_LEAD_DAYS);
    if utc > max_time {
        return Err(AnnouncementError::Validation(format!(
            "Announcements cannot be scheduled more than {MAX_LEAD_DAYS} days in advance."
        )));
    }
    Ok(utc.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// Fast syntactic check for an IANA timezone name before verifying against PostgreSQL `pg_timezone_names`.
pub fn validate_iana_timezone_syntax(raw: &str) -> AnnouncementResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 50 {
        return Err(AnnouncementError::Validation(
            "Timezone must be a valid IANA timezone name (e.g. America/New_York or UTC)."
                .to_string(),
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b'.'))
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains("..")
    {
        return Err(AnnouncementError::Validation(format!(
            "'{trimmed}' is not a valid IANA timezone (e.g. America/New_York, Europe/London, UTC)."
        )));
    }
    Ok(trimmed.to_string())
}

/// Validate an IANA timezone name against PostgreSQL's built-in `pg_timezone_names` catalog,
/// returning its canonical casing (e.g. `America/New_York`, `UTC`).
pub async fn validate_iana_timezone_db(pool: &PgPool, raw: &str) -> AnnouncementResult<String> {
    let candidate = validate_iana_timezone_syntax(raw)?;
    let found: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT name
        FROM pg_timezone_names
        WHERE LOWER(name) = LOWER($1)
          AND name NOT LIKE 'posix/%'
          AND name NOT LIKE 'right/%'
        LIMIT 1
        "#,
    )
    .bind(&candidate)
    .fetch_optional(pool)
    .await?;

    found.map(|(name,)| name).ok_or_else(|| {
        AnnouncementError::Validation(format!(
            "'{candidate}' is not a valid IANA timezone (e.g. America/New_York, Europe/London, UTC)."
        ))
    })
}

pub async fn get_settings(
    pool: &PgPool,
    guild_id: u64,
) -> AnnouncementResult<ProfileBirthdaySettingsRow> {
    let row: Option<ProfileBirthdaySettingsRow> = sqlx::query_as(
        r#"
        SELECT
            guild_id, scheduled_announcements_enabled, birthday_announcements_enabled,
            birthday_channel_id, guild_timezone, birthday_announce_hour,
            birthday_message_template, updated_at
        FROM profile_birthday_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row.unwrap_or_else(|| ProfileBirthdaySettingsRow::defaults_for(guild_id)))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    input: &UpdateProfileBirthdaySettings,
) -> AnnouncementResult<ProfileBirthdaySettingsRow> {
    let tz = validate_iana_timezone_db(pool, &input.guild_timezone).await?;
    if !(0..=23).contains(&input.birthday_announce_hour) {
        return Err(AnnouncementError::Validation(
            "Birthday announcement hour must be between 0 and 23.".to_string(),
        ));
    }
    let clean_tpl = sanitize_control_chars(&input.birthday_message_template);
    let template = if clean_tpl.is_empty() {
        DEFAULT_BIRTHDAY_TEMPLATE.to_string()
    } else if clean_tpl.chars().count() > BIRTHDAY_TEMPLATE_MAX_LEN {
        return Err(AnnouncementError::Validation(format!(
            "Birthday message template cannot exceed {BIRTHDAY_TEMPLATE_MAX_LEN} characters."
        )));
    } else {
        clean_tpl
    };
    if input.birthday_announcements_enabled && input.birthday_channel_id.is_none() {
        return Err(AnnouncementError::Validation(
            "Choose a Birthday Announcement channel before enabling daily birthday posts."
                .to_string(),
        ));
    }

    let row: ProfileBirthdaySettingsRow = sqlx::query_as(
        r#"
        INSERT INTO profile_birthday_settings (
            guild_id, scheduled_announcements_enabled, birthday_announcements_enabled,
            birthday_channel_id, guild_timezone, birthday_announce_hour,
            birthday_message_template, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            scheduled_announcements_enabled = EXCLUDED.scheduled_announcements_enabled,
            birthday_announcements_enabled = EXCLUDED.birthday_announcements_enabled,
            birthday_channel_id = EXCLUDED.birthday_channel_id,
            guild_timezone = EXCLUDED.guild_timezone,
            birthday_announce_hour = EXCLUDED.birthday_announce_hour,
            birthday_message_template = EXCLUDED.birthday_message_template,
            updated_at = utc_now_iso()
        RETURNING
            guild_id, scheduled_announcements_enabled, birthday_announcements_enabled,
            birthday_channel_id, guild_timezone, birthday_announce_hour,
            birthday_message_template, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(input.scheduled_announcements_enabled)
    .bind(input.birthday_announcements_enabled)
    .bind(input.birthday_channel_id.map(|id| id as i64))
    .bind(&tz)
    .bind(input.birthday_announce_hour)
    .bind(&template)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

#[derive(Debug, Clone)]
pub struct ScheduledMessageInput<'a> {
    pub channel_id: u64,
    pub content: &'a str,
    pub mention_mode: Option<&'a str>,
    pub scheduled_at_iso: &'a str,
}

pub async fn create_scheduled_message(
    pool: &PgPool,
    guild_id: u64,
    created_by: u64,
    input: &ScheduledMessageInput<'_>,
    now: DateTime<Utc>,
) -> AnnouncementResult<ScheduledMessageRow> {
    let clean_content = validate_scheduled_content(input.content)?;
    let mode = normalize_mention_mode(input.mention_mode)?;
    let canonical_sched = validate_scheduled_at(input.scheduled_at_iso, now)?;

    let row: ScheduledMessageRow = sqlx::query_as(
        r#"
        INSERT INTO scheduled_messages (
            guild_id, channel_id, content, mention_mode, scheduled_at, created_by
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING
            id, guild_id, channel_id, content, mention_mode, scheduled_at,
            created_by, posted_at, posted_message_id, failed_at, failure_reason,
            claimed_at, retry_count, next_retry_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(input.channel_id as i64)
    .bind(&clean_content)
    .bind(mode)
    .bind(&canonical_sched)
    .bind(created_by as i64)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

pub async fn update_pending_scheduled_message(
    pool: &PgPool,
    guild_id: u64,
    id: i64,
    input: &ScheduledMessageInput<'_>,
    now: DateTime<Utc>,
) -> AnnouncementResult<ScheduledMessageRow> {
    let clean_content = validate_scheduled_content(input.content)?;
    let mode = normalize_mention_mode(input.mention_mode)?;
    let canonical_sched = validate_scheduled_at(input.scheduled_at_iso, now)?;

    let existing = get_scheduled_message(pool, guild_id, id).await?;
    let Some(row) = existing else {
        return Err(AnnouncementError::NotFound(
            "Scheduled announcement not found.".to_string(),
        ));
    };
    if row.posted_at.is_some() {
        return Err(AnnouncementError::Conflict(
            "This announcement has already been posted and can no longer be edited.".to_string(),
        ));
    }
    if row.claimed_at.is_some() && row.failed_at.is_none() {
        return Err(AnnouncementError::Conflict(
            "This announcement is currently being delivered and cannot be edited right now."
                .to_string(),
        ));
    }

    let updated: Option<ScheduledMessageRow> = sqlx::query_as(
        r#"
        UPDATE scheduled_messages
        SET channel_id = $3,
            content = $4,
            mention_mode = $5,
            scheduled_at = $6,
            failed_at = NULL,
            failure_reason = NULL,
            claimed_at = NULL,
            retry_count = 0,
            next_retry_at = NULL,
            updated_at = utc_now_iso()
        WHERE id = $1
          AND guild_id = $2
          AND posted_at IS NULL
          AND (claimed_at IS NULL OR failed_at IS NOT NULL)
        RETURNING
            id, guild_id, channel_id, content, mention_mode, scheduled_at,
            created_by, posted_at, posted_message_id, failed_at, failure_reason,
            claimed_at, retry_count, next_retry_at, created_at, updated_at
        "#,
    )
    .bind(id)
    .bind(guild_id as i64)
    .bind(input.channel_id as i64)
    .bind(&clean_content)
    .bind(mode)
    .bind(&canonical_sched)
    .fetch_optional(pool)
    .await?;

    updated.ok_or_else(|| {
        AnnouncementError::Conflict(
            "This announcement is already being delivered or was posted before your edit could be saved."
                .to_string(),
        )
    })
}

pub async fn get_scheduled_message(
    pool: &PgPool,
    guild_id: u64,
    id: i64,
) -> AnnouncementResult<Option<ScheduledMessageRow>> {
    let row: Option<ScheduledMessageRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, channel_id, content, mention_mode, scheduled_at,
            created_by, posted_at, posted_message_id, failed_at, failure_reason,
            claimed_at, retry_count, next_retry_at, created_at, updated_at
        FROM scheduled_messages
        WHERE id = $1 AND guild_id = $2
        "#,
    )
    .bind(id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_scheduled_messages(
    pool: &PgPool,
    guild_id: u64,
    status: ScheduledStatusFilter,
    limit: i64,
    offset: i64,
) -> AnnouncementResult<(Vec<ScheduledMessageRow>, i64)> {
    let clamped_limit = limit.clamp(1, 100);
    let clamped_offset = offset.clamp(0, 100_000);

    let where_clause = match status {
        ScheduledStatusFilter::All => "guild_id = $1",
        ScheduledStatusFilter::Pending => {
            "guild_id = $1 AND posted_at IS NULL AND failed_at IS NULL"
        }
        ScheduledStatusFilter::Posted => "guild_id = $1 AND posted_at IS NOT NULL",
        ScheduledStatusFilter::Failed => "guild_id = $1 AND failed_at IS NOT NULL",
    };

    let order_clause = match status {
        ScheduledStatusFilter::Pending => "scheduled_at ASC, id ASC",
        _ => {
            "CASE WHEN posted_at IS NULL AND failed_at IS NULL THEN 0 ELSE 1 END ASC, scheduled_at DESC, id DESC"
        }
    };

    let count_sql = format!("SELECT COUNT(*) FROM scheduled_messages WHERE {where_clause}");
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(count_sql))
        .bind(guild_id as i64)
        .fetch_one(pool)
        .await?;

    let list_sql = format!(
        r#"
        SELECT
            id, guild_id, channel_id, content, mention_mode, scheduled_at,
            created_by, posted_at, posted_message_id, failed_at, failure_reason,
            claimed_at, retry_count, next_retry_at, created_at, updated_at
        FROM scheduled_messages
        WHERE {where_clause}
        ORDER BY {order_clause}
        LIMIT $2 OFFSET $3
        "#
    );
    let rows: Vec<ScheduledMessageRow> = sqlx::query_as(sqlx::AssertSqlSafe(list_sql))
        .bind(guild_id as i64)
        .bind(clamped_limit)
        .bind(clamped_offset)
        .fetch_all(pool)
        .await?;

    Ok((rows, total))
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScheduledCounts {
    pub pending: i64,
    pub posted: i64,
    pub failed: i64,
}

pub async fn count_by_status(pool: &PgPool, guild_id: u64) -> AnnouncementResult<ScheduledCounts> {
    let (pending, posted, failed): (i64, i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE posted_at IS NULL AND failed_at IS NULL),
            COUNT(*) FILTER (WHERE posted_at IS NOT NULL),
            COUNT(*) FILTER (WHERE failed_at IS NOT NULL)
        FROM scheduled_messages
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;
    Ok(ScheduledCounts {
        pending,
        posted,
        failed,
    })
}

/// Cancel a pending (or remove a failed) scheduled message. Posted or currently sending rows cannot be cancelled.
pub async fn cancel_scheduled_message(
    pool: &PgPool,
    guild_id: u64,
    id: i64,
) -> AnnouncementResult<ScheduledMessageRow> {
    let existing = get_scheduled_message(pool, guild_id, id).await?;
    let Some(row) = existing else {
        return Err(AnnouncementError::NotFound(
            "Scheduled announcement not found.".to_string(),
        ));
    };
    if row.posted_at.is_some() {
        return Err(AnnouncementError::Conflict(
            "This announcement has already been posted and cannot be cancelled.".to_string(),
        ));
    }
    if row.claimed_at.is_some() && row.failed_at.is_none() {
        return Err(AnnouncementError::Conflict(
            "This announcement is currently being delivered and cannot be cancelled right now."
                .to_string(),
        ));
    }

    let deleted: Option<ScheduledMessageRow> = sqlx::query_as(
        r#"
        DELETE FROM scheduled_messages
        WHERE id = $1
          AND guild_id = $2
          AND posted_at IS NULL
          AND (claimed_at IS NULL OR failed_at IS NOT NULL)
        RETURNING
            id, guild_id, channel_id, content, mention_mode, scheduled_at,
            created_by, posted_at, posted_message_id, failed_at, failure_reason,
            claimed_at, retry_count, next_retry_at, created_at, updated_at
        "#,
    )
    .bind(id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    deleted.ok_or_else(|| {
        AnnouncementError::Conflict(
            "This announcement is already being delivered or was posted before it could be cancelled."
                .to_string(),
        )
    })
}

/// Find unclaimed pending scheduled messages whose `scheduled_at <= now` and backoff window elapsed.
pub async fn find_pending_due(
    pool: &PgPool,
    guild_id: u64,
    now: DateTime<Utc>,
    limit: i64,
) -> AnnouncementResult<Vec<ScheduledMessageRow>> {
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows: Vec<ScheduledMessageRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, channel_id, content, mention_mode, scheduled_at,
            created_by, posted_at, posted_message_id, failed_at, failure_reason,
            claimed_at, retry_count, next_retry_at, created_at, updated_at
        FROM scheduled_messages
        WHERE guild_id = $1
          AND posted_at IS NULL
          AND failed_at IS NULL
          AND claimed_at IS NULL
          AND scheduled_at <= $2
          AND (next_retry_at IS NULL OR next_retry_at <= $2)
        ORDER BY scheduled_at ASC, id ASC
        LIMIT $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Atomically claim due pending scheduled messages (`claimed_at = now`) using `FOR UPDATE SKIP LOCKED`
/// so concurrent ticks or transient DB failures after Discord accepts a message never duplicate-post.
pub async fn claim_due_scheduled_messages(
    pool: &PgPool,
    guild_id: u64,
    now: DateTime<Utc>,
    limit: i64,
) -> AnnouncementResult<Vec<ScheduledMessageRow>> {
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows: Vec<ScheduledMessageRow> = sqlx::query_as(
        r#"
        WITH due AS (
            SELECT id
            FROM scheduled_messages
            WHERE guild_id = $1
              AND posted_at IS NULL
              AND failed_at IS NULL
              AND claimed_at IS NULL
              AND scheduled_at <= $2
              AND (next_retry_at IS NULL OR next_retry_at <= $2)
            ORDER BY scheduled_at ASC, id ASC
            LIMIT $3
            FOR UPDATE SKIP LOCKED
        )
        UPDATE scheduled_messages sm
        SET claimed_at = $2,
            updated_at = utc_now_iso()
        FROM due
        WHERE sm.id = due.id
        RETURNING
            sm.id, sm.guild_id, sm.channel_id, sm.content, sm.mention_mode, sm.scheduled_at,
            sm.created_by, sm.posted_at, sm.posted_message_id, sm.failed_at, sm.failure_reason,
            sm.claimed_at, sm.retry_count, sm.next_retry_at, sm.created_at, sm.updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Release a claim ONLY when delivery was aborted BEFORE calling Discord (e.g. cold guild cache),
/// allowing the next tick to retry safely. Never call this after Discord may have accepted the post.
pub async fn release_scheduled_message_claim(pool: &PgPool, id: i64) -> AnnouncementResult<bool> {
    let res = sqlx::query(
        r#"
        UPDATE scheduled_messages
        SET claimed_at = NULL,
            updated_at = utc_now_iso()
        WHERE id = $1 AND posted_at IS NULL AND failed_at IS NULL AND claimed_at IS NOT NULL
        "#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Record a transient Discord rejection (HTTP 429/408/5xx) on a claimed scheduled announcement.
/// Releases the claim with exponential backoff (`2m, 4m, 8m, 16m`) up to
/// `MAX_SCHEDULED_TRANSIENT_RETRIES` attempts, then transitions permanently to `failed` so no
/// announcement can loop infinitely.
pub async fn schedule_transient_retry_or_fail(
    pool: &PgPool,
    id: i64,
    reason: &str,
    now: DateTime<Utc>,
) -> AnnouncementResult<ScheduledRetryOutcome> {
    let mut tx = pool.begin().await?;
    let existing: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT retry_count
        FROM scheduled_messages
        WHERE id = $1 AND posted_at IS NULL AND failed_at IS NULL
        FOR UPDATE
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((current_retries,)) = existing else {
        tx.commit().await?;
        return Ok(ScheduledRetryOutcome::NotPending);
    };

    let next_retries = current_retries.saturating_add(1);
    let clean_reason =
        serde_snowflake::truncate_chars(&sanitize_control_chars(reason), FAILURE_REASON_MAX_LEN);

    if next_retries >= MAX_SCHEDULED_TRANSIENT_RETRIES {
        let final_reason = serde_snowflake::truncate_chars(
            &format!(
                "Failed after {next_retries} transient delivery attempts: {}",
                if clean_reason.is_empty() {
                    "transient Discord error"
                } else {
                    clean_reason.as_str()
                }
            ),
            FAILURE_REASON_MAX_LEN,
        );
        sqlx::query(
            r#"
            UPDATE scheduled_messages
            SET retry_count = $2,
                claimed_at = NULL,
                next_retry_at = NULL,
                failed_at = utc_now_iso(),
                failure_reason = $3,
                updated_at = utc_now_iso()
            WHERE id = $1 AND posted_at IS NULL AND failed_at IS NULL
            "#,
        )
        .bind(id)
        .bind(next_retries)
        .bind(&final_reason)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(ScheduledRetryOutcome::ExhaustedAndFailed);
    }

    // Exponential backoff: 2m, 4m, 8m, 16m (capped at 60m).
    let shift = (next_retries.saturating_sub(1) as u32).min(5);
    let backoff_secs = (120i64.saturating_mul(1i64 << shift)).min(3_600);
    let next_retry_at = (now + Duration::seconds(backoff_secs))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    sqlx::query(
        r#"
        UPDATE scheduled_messages
        SET retry_count = $2,
            claimed_at = NULL,
            next_retry_at = $3,
            updated_at = utc_now_iso()
        WHERE id = $1 AND posted_at IS NULL AND failed_at IS NULL
        "#,
    )
    .bind(id)
    .bind(next_retries)
    .bind(&next_retry_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ScheduledRetryOutcome::ScheduledRetry {
        retry_count: next_retries,
        next_retry_at,
    })
}

/// Mark stale in-flight claims (older than `stale_before`) as failed rather than auto-retrying,
/// preserving at-most-once delivery semantics (especially for `@everyone` announcements).
pub async fn fail_stale_claimed_scheduled_messages(
    pool: &PgPool,
    guild_id: u64,
    stale_before: DateTime<Utc>,
) -> AnnouncementResult<u64> {
    let cutoff_iso = stale_before.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let res = sqlx::query(
        r#"
        UPDATE scheduled_messages
        SET failed_at = utc_now_iso(),
            failure_reason = 'Delivery interrupted before confirmation; verify channel before rescheduling.',
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND posted_at IS NULL
          AND failed_at IS NULL
          AND claimed_at IS NOT NULL
          AND claimed_at <= $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&cutoff_iso)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Idempotently mark a pending scheduled message as posted. Returns `true` if transitioned.
pub async fn mark_posted(
    pool: &PgPool,
    id: i64,
    posted_message_id: Option<u64>,
) -> AnnouncementResult<bool> {
    let res = sqlx::query(
        r#"
        UPDATE scheduled_messages
        SET posted_at = utc_now_iso(),
            posted_message_id = $2,
            updated_at = utc_now_iso()
        WHERE id = $1 AND posted_at IS NULL AND failed_at IS NULL
        "#,
    )
    .bind(id)
    .bind(posted_message_id.map(|m| m as i64))
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Idempotently mark a pending scheduled message as permanently failed. Returns `true` if transitioned.
pub async fn mark_failed(pool: &PgPool, id: i64, reason: &str) -> AnnouncementResult<bool> {
    let clean_reason =
        serde_snowflake::truncate_chars(&sanitize_control_chars(reason), FAILURE_REASON_MAX_LEN);
    let res = sqlx::query(
        r#"
        UPDATE scheduled_messages
        SET failed_at = utc_now_iso(),
            failure_reason = $2,
            updated_at = utc_now_iso()
        WHERE id = $1 AND posted_at IS NULL AND failed_at IS NULL
        "#,
    )
    .bind(id)
    .bind(if clean_reason.is_empty() {
        "Permanent delivery failure".to_string()
    } else {
        clean_reason
    })
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_scheduled_at_and_content() {
        let now = Utc::now();
        assert!(validate_scheduled_at("not-a-date", now).is_err());
        assert!(validate_scheduled_at(&(now - Duration::minutes(5)).to_rfc3339(), now).is_err());
        assert!(validate_scheduled_at(&(now + Duration::seconds(30)).to_rfc3339(), now).is_err());
        assert!(validate_scheduled_at(&(now + Duration::days(400)).to_rfc3339(), now).is_err());
        assert!(validate_scheduled_at(&(now + Duration::minutes(5)).to_rfc3339(), now).is_ok());

        assert!(validate_scheduled_content("   ").is_err());
        assert!(validate_scheduled_content(&"a".repeat(2001)).is_err());
        assert_eq!(
            validate_scheduled_content("  Hello\u{202E} world!\nLine 2  ").unwrap(),
            "Hello world!\nLine 2"
        );
    }

    #[test]
    fn validates_iana_timezone_syntax() {
        assert_eq!(
            validate_iana_timezone_syntax("America/New_York").unwrap(),
            "America/New_York"
        );
        assert_eq!(validate_iana_timezone_syntax("UTC").unwrap(), "UTC");
        assert!(validate_iana_timezone_syntax("America/New York").is_err());
        assert!(validate_iana_timezone_syntax("../UTC").is_err());
        assert!(validate_iana_timezone_syntax("").is_err());
    }
}
