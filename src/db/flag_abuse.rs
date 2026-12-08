use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::db::privacy::sanitize_control_chars;
use crate::serde_snowflake;

pub const SOURCE_MANUAL: &str = "manual";
pub const SOURCE_AUTO_FALSE_ALARM: &str = "auto_false_alarm";
pub const SOURCE_AUTO_BURST: &str = "auto_burst";

pub const EVENT_CHANNEL_VELOCITY: &str = "channel_velocity_escalation";
pub const EVENT_MEMBER_BURST: &str = "member_burst_pattern";
pub const EVENT_MEMBER_CROSS_CHANNEL: &str = "member_cross_channel_pattern";
pub const EVENT_MEMBER_FALSE_ALARM: &str = "member_false_alarm_pattern";

pub const MIN_RESTRICTION_HOURS: i64 = 1;
pub const MAX_RESTRICTION_HOURS: i64 = 720;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagAbuseError {
    Validation(String),
    NotFound(String),
    Conflict(String),
    Database(String),
}

impl std::fmt::Display for FlagAbuseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) | Self::NotFound(m) | Self::Conflict(m) | Self::Database(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for FlagAbuseError {}

impl From<sqlx::Error> for FlagAbuseError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type FlagAbuseResult<T> = Result<T, FlagAbuseError>;

fn restriction_advisory_key(guild_id: u64, user_id: u64) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in b"safety_flag_restrictions:" {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in guild_id.to_be_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in user_id.to_be_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash as i64
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct SafetyFlagSettings {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub daily_flag_cap: i64,
    pub velocity_escalation_enabled: bool,
    pub velocity_window_minutes: i64,
    pub velocity_threshold: i64,
    pub velocity_distinct_reporters_min: i64,
    pub velocity_cooldown_minutes: i64,
    pub repeat_pattern_enabled: bool,
    pub burst_window_minutes: i64,
    pub burst_threshold: i64,
    pub cross_channel_window_minutes: i64,
    pub cross_channel_threshold: i64,
    pub false_alarm_window_days: i64,
    pub false_alarm_threshold: i64,
    pub pattern_alert_cooldown_minutes: i64,
    pub auto_restrict_enabled: bool,
    pub auto_restrict_false_alarm_threshold: i64,
    pub auto_restrict_burst_threshold: i64,
    pub auto_restrict_duration_hours: i64,
    pub default_manual_restriction_hours: i64,
    pub dm_on_restriction_change: bool,
    pub updated_at: String,
}

impl SafetyFlagSettings {
    pub fn defaults_for_guild(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            daily_flag_cap: 5,
            velocity_escalation_enabled: true,
            velocity_window_minutes: 10,
            velocity_threshold: 3,
            velocity_distinct_reporters_min: 2,
            velocity_cooldown_minutes: 15,
            repeat_pattern_enabled: true,
            burst_window_minutes: 30,
            burst_threshold: 3,
            cross_channel_window_minutes: 60,
            cross_channel_threshold: 3,
            false_alarm_window_days: 14,
            false_alarm_threshold: 3,
            pattern_alert_cooldown_minutes: 60,
            auto_restrict_enabled: true,
            auto_restrict_false_alarm_threshold: 5,
            auto_restrict_burst_threshold: 5,
            auto_restrict_duration_hours: 24,
            default_manual_restriction_hours: 24,
            dm_on_restriction_change: true,
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SafetyFlagSettingsInput {
    pub daily_flag_cap: i64,
    pub velocity_escalation_enabled: bool,
    pub velocity_window_minutes: i64,
    pub velocity_threshold: i64,
    pub velocity_distinct_reporters_min: i64,
    pub velocity_cooldown_minutes: i64,
    pub repeat_pattern_enabled: bool,
    pub burst_window_minutes: i64,
    pub burst_threshold: i64,
    pub cross_channel_window_minutes: i64,
    pub cross_channel_threshold: i64,
    pub false_alarm_window_days: i64,
    pub false_alarm_threshold: i64,
    pub pattern_alert_cooldown_minutes: i64,
    pub auto_restrict_enabled: bool,
    pub auto_restrict_false_alarm_threshold: i64,
    pub auto_restrict_burst_threshold: i64,
    pub auto_restrict_duration_hours: i64,
    pub default_manual_restriction_hours: i64,
    pub dm_on_restriction_change: bool,
}

fn check_range(val: i64, min: i64, max: i64, label: &str) -> FlagAbuseResult<()> {
    if !(min..=max).contains(&val) {
        return Err(FlagAbuseError::Validation(format!(
            "{label} must be between {min} and {max}."
        )));
    }
    Ok(())
}

pub fn validate_settings_input(input: &SafetyFlagSettingsInput) -> FlagAbuseResult<()> {
    check_range(input.daily_flag_cap, 1, 50, "Daily flag cap")?;
    check_range(
        input.velocity_window_minutes,
        2,
        60,
        "Velocity window (minutes)",
    )?;
    check_range(input.velocity_threshold, 2, 20, "Velocity flag threshold")?;
    check_range(
        input.velocity_distinct_reporters_min,
        1,
        10,
        "Velocity distinct reporters minimum",
    )?;
    if input.velocity_distinct_reporters_min > input.velocity_threshold {
        return Err(FlagAbuseError::Validation(
            "Velocity distinct reporters minimum cannot exceed the velocity flag threshold."
                .to_string(),
        ));
    }
    check_range(
        input.velocity_cooldown_minutes,
        1,
        120,
        "Velocity alert cooldown (minutes)",
    )?;
    if input.velocity_cooldown_minutes < input.velocity_window_minutes {
        return Err(FlagAbuseError::Validation(
            "Velocity alert cooldown (minutes) must be greater than or equal to the velocity window (minutes)."
                .to_string(),
        ));
    }
    check_range(input.burst_window_minutes, 5, 240, "Burst window (minutes)")?;
    check_range(input.burst_threshold, 2, 20, "Burst flag threshold")?;
    check_range(
        input.cross_channel_window_minutes,
        5,
        360,
        "Cross-channel window (minutes)",
    )?;
    check_range(
        input.cross_channel_threshold,
        2,
        15,
        "Cross-channel threshold",
    )?;
    check_range(
        input.false_alarm_window_days,
        1,
        90,
        "False-alarm window (days)",
    )?;
    check_range(
        input.false_alarm_threshold,
        2,
        20,
        "False-alarm alert threshold",
    )?;
    check_range(
        input.pattern_alert_cooldown_minutes,
        5,
        1440,
        "Pattern alert cooldown (minutes)",
    )?;
    check_range(
        input.auto_restrict_false_alarm_threshold,
        2,
        30,
        "Auto-restrict false-alarm threshold",
    )?;
    check_range(
        input.auto_restrict_burst_threshold,
        3,
        30,
        "Auto-restrict burst threshold",
    )?;
    check_range(
        input.auto_restrict_duration_hours,
        MIN_RESTRICTION_HOURS,
        MAX_RESTRICTION_HOURS,
        "Auto-restrict duration (hours)",
    )?;
    check_range(
        input.default_manual_restriction_hours,
        MIN_RESTRICTION_HOURS,
        MAX_RESTRICTION_HOURS,
        "Default manual restriction duration (hours)",
    )?;
    Ok(())
}

pub async fn get_settings(pool: &PgPool, guild_id: u64) -> FlagAbuseResult<SafetyFlagSettings> {
    let row: Option<SafetyFlagSettings> = sqlx::query_as(
        r#"
        SELECT
            guild_id,
            daily_flag_cap,
            velocity_escalation_enabled,
            velocity_window_minutes,
            velocity_threshold,
            velocity_distinct_reporters_min,
            velocity_cooldown_minutes,
            repeat_pattern_enabled,
            burst_window_minutes,
            burst_threshold,
            cross_channel_window_minutes,
            cross_channel_threshold,
            false_alarm_window_days,
            false_alarm_threshold,
            pattern_alert_cooldown_minutes,
            auto_restrict_enabled,
            auto_restrict_false_alarm_threshold,
            auto_restrict_burst_threshold,
            auto_restrict_duration_hours,
            default_manual_restriction_hours,
            dm_on_restriction_change,
            updated_at
        FROM safety_flag_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row.unwrap_or_else(|| SafetyFlagSettings::defaults_for_guild(guild_id)))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    input: &SafetyFlagSettingsInput,
) -> FlagAbuseResult<SafetyFlagSettings> {
    validate_settings_input(input)?;
    let row: SafetyFlagSettings = sqlx::query_as(
        r#"
        INSERT INTO safety_flag_settings (
            guild_id,
            daily_flag_cap,
            velocity_escalation_enabled,
            velocity_window_minutes,
            velocity_threshold,
            velocity_distinct_reporters_min,
            velocity_cooldown_minutes,
            repeat_pattern_enabled,
            burst_window_minutes,
            burst_threshold,
            cross_channel_window_minutes,
            cross_channel_threshold,
            false_alarm_window_days,
            false_alarm_threshold,
            pattern_alert_cooldown_minutes,
            auto_restrict_enabled,
            auto_restrict_false_alarm_threshold,
            auto_restrict_burst_threshold,
            auto_restrict_duration_hours,
            default_manual_restriction_hours,
            dm_on_restriction_change,
            updated_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
            $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, utc_now_iso()
        )
        ON CONFLICT (guild_id) DO UPDATE SET
            daily_flag_cap = EXCLUDED.daily_flag_cap,
            velocity_escalation_enabled = EXCLUDED.velocity_escalation_enabled,
            velocity_window_minutes = EXCLUDED.velocity_window_minutes,
            velocity_threshold = EXCLUDED.velocity_threshold,
            velocity_distinct_reporters_min = EXCLUDED.velocity_distinct_reporters_min,
            velocity_cooldown_minutes = EXCLUDED.velocity_cooldown_minutes,
            repeat_pattern_enabled = EXCLUDED.repeat_pattern_enabled,
            burst_window_minutes = EXCLUDED.burst_window_minutes,
            burst_threshold = EXCLUDED.burst_threshold,
            cross_channel_window_minutes = EXCLUDED.cross_channel_window_minutes,
            cross_channel_threshold = EXCLUDED.cross_channel_threshold,
            false_alarm_window_days = EXCLUDED.false_alarm_window_days,
            false_alarm_threshold = EXCLUDED.false_alarm_threshold,
            pattern_alert_cooldown_minutes = EXCLUDED.pattern_alert_cooldown_minutes,
            auto_restrict_enabled = EXCLUDED.auto_restrict_enabled,
            auto_restrict_false_alarm_threshold = EXCLUDED.auto_restrict_false_alarm_threshold,
            auto_restrict_burst_threshold = EXCLUDED.auto_restrict_burst_threshold,
            auto_restrict_duration_hours = EXCLUDED.auto_restrict_duration_hours,
            default_manual_restriction_hours = EXCLUDED.default_manual_restriction_hours,
            dm_on_restriction_change = EXCLUDED.dm_on_restriction_change,
            updated_at = utc_now_iso()
        RETURNING
            guild_id,
            daily_flag_cap,
            velocity_escalation_enabled,
            velocity_window_minutes,
            velocity_threshold,
            velocity_distinct_reporters_min,
            velocity_cooldown_minutes,
            repeat_pattern_enabled,
            burst_window_minutes,
            burst_threshold,
            cross_channel_window_minutes,
            cross_channel_threshold,
            false_alarm_window_days,
            false_alarm_threshold,
            pattern_alert_cooldown_minutes,
            auto_restrict_enabled,
            auto_restrict_false_alarm_threshold,
            auto_restrict_burst_threshold,
            auto_restrict_duration_hours,
            default_manual_restriction_hours,
            dm_on_restriction_change,
            updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(input.daily_flag_cap)
    .bind(input.velocity_escalation_enabled)
    .bind(input.velocity_window_minutes)
    .bind(input.velocity_threshold)
    .bind(input.velocity_distinct_reporters_min)
    .bind(input.velocity_cooldown_minutes)
    .bind(input.repeat_pattern_enabled)
    .bind(input.burst_window_minutes)
    .bind(input.burst_threshold)
    .bind(input.cross_channel_window_minutes)
    .bind(input.cross_channel_threshold)
    .bind(input.false_alarm_window_days)
    .bind(input.false_alarm_threshold)
    .bind(input.pattern_alert_cooldown_minutes)
    .bind(input.auto_restrict_enabled)
    .bind(input.auto_restrict_false_alarm_threshold)
    .bind(input.auto_restrict_burst_threshold)
    .bind(input.auto_restrict_duration_hours)
    .bind(input.default_manual_restriction_hours)
    .bind(input.dm_on_restriction_change)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

// ── Temporary Flag Restrictions ─────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct FlagRestrictionRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub source: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub moderator_id: i64,
    pub reason: String,
    pub trigger_summary: Option<String>,
    pub case_id: Option<i64>,
    pub expires_at: String,
    pub lifted_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub lifted_by: Option<i64>,
    pub lifted_reason: Option<String>,
    pub restore_notified: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl FlagRestrictionRow {
    pub fn is_currently_active(&self, now: DateTime<Utc>) -> bool {
        if self.lifted_at.is_some() {
            return false;
        }
        DateTime::parse_from_rfc3339(&self.expires_at)
            .map(|dt| dt.with_timezone(&Utc) > now)
            .unwrap_or(false)
    }
}

pub struct NewFlagRestriction<'a> {
    pub guild_id: u64,
    pub user_id: u64,
    pub source: &'a str,
    pub moderator_id: u64,
    pub reason: &'a str,
    pub trigger_summary: Option<&'a str>,
    pub case_id: Option<i64>,
    pub duration_hours: i64,
}

pub async fn create_restriction(
    pool: &PgPool,
    input: &NewFlagRestriction<'_>,
) -> FlagAbuseResult<FlagRestrictionRow> {
    if !matches!(
        input.source,
        SOURCE_MANUAL | SOURCE_AUTO_FALSE_ALARM | SOURCE_AUTO_BURST
    ) {
        return Err(FlagAbuseError::Validation(
            "Invalid flag restriction source.".to_string(),
        ));
    }
    if !(MIN_RESTRICTION_HOURS..=MAX_RESTRICTION_HOURS).contains(&input.duration_hours) {
        return Err(FlagAbuseError::Validation(format!(
            "Restriction duration must be between {MIN_RESTRICTION_HOURS} and {MAX_RESTRICTION_HOURS} hours."
        )));
    }
    let clean_reason = sanitize_control_chars(input.reason);
    let reason_len = clean_reason.chars().count();
    if !(3..=450).contains(&reason_len) {
        return Err(FlagAbuseError::Validation(
            "Restriction reason must be between 3 and 450 characters.".to_string(),
        ));
    }
    let clean_trigger = input
        .trigger_summary
        .map(sanitize_control_chars)
        .filter(|s| !s.is_empty())
        .map(|s| serde_snowflake::truncate_chars(&s, 500));

    let expires_at = (Utc::now() + Duration::hours(input.duration_hours))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(restriction_advisory_key(input.guild_id, input.user_id))
        .execute(&mut *tx)
        .await?;

    // Close any already-expired active row for this user first so real-time expiry matches
    // the partial unique index even before the 60s background worker runs.
    sqlx::query(
        r#"
        UPDATE safety_flag_restrictions
        SET lifted_at = utc_now_iso(),
            lifted_by = 0,
            lifted_reason = 'Temporary flag restriction expired automatically',
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND user_id = $2
          AND lifted_at IS NULL
          AND expires_at <= utc_now_iso()
        "#,
    )
    .bind(input.guild_id as i64)
    .bind(input.user_id as i64)
    .execute(&mut *tx)
    .await?;

    let inserted: Result<FlagRestrictionRow, sqlx::Error> = sqlx::query_as(
        r#"
        INSERT INTO safety_flag_restrictions (
            guild_id, user_id, source, moderator_id, reason, trigger_summary, case_id, expires_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        RETURNING
            id, guild_id, user_id, source, moderator_id, reason, trigger_summary, case_id,
            expires_at, lifted_at, lifted_by, lifted_reason, restore_notified, created_at, updated_at
        "#,
    )
    .bind(input.guild_id as i64)
    .bind(input.user_id as i64)
    .bind(input.source)
    .bind(input.moderator_id as i64)
    .bind(&clean_reason)
    .bind(clean_trigger.as_deref())
    .bind(input.case_id)
    .bind(&expires_at)
    .fetch_one(&mut *tx)
    .await;

    match inserted {
        Ok(row) => {
            tx.commit().await?;
            Ok(row)
        }
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            Err(FlagAbuseError::Conflict(
                "This member already has an active safety flag restriction.".to_string(),
            ))
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn set_restriction_case_id(
    pool: &PgPool,
    guild_id: u64,
    restriction_id: i64,
    case_id: i64,
) -> FlagAbuseResult<()> {
    sqlx::query(
        r#"
        UPDATE safety_flag_restrictions
        SET case_id = $3, updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(restriction_id)
    .bind(case_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Return the `created_at` timestamp of the user's most recent safety flag restriction in this
/// guild (whether currently active, expired/served, or staff-lifted) so flags created before
/// that restriction cannot re-trigger repeat-pattern alerts or automatic re-restrictions.
pub async fn get_latest_restriction_created_at(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> FlagAbuseResult<Option<DateTime<Utc>>> {
    let row: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT created_at
        FROM safety_flag_restrictions
        WHERE guild_id = $1
          AND user_id = $2
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row.and_then(|(raw,)| {
        DateTime::parse_from_rfc3339(&raw)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    }))
}

/// Returns `true` when `reporter_id`'s most recent non-deleted channel flag in `(guild_id, channel_id)`
/// since `since` is a `yellow` flag (meaning it has not yet been escalated to `red` in this channel
/// and qualifies for the 5-minute same-channel crisis `/yellow -> /red` daily-cap exemption).
pub async fn has_escalatable_yellow_flag(
    pool: &PgPool,
    guild_id: u64,
    reporter_id: u64,
    channel_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<bool> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let row: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT warning_type
        FROM warnings
        WHERE guild_id = $1
          AND channel_id = $2
          AND user_id IS NULL
          AND moderator_id = $3
          AND deleted_at IS NULL
          AND created_at >= $4
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(reporter_id as i64)
    .bind(&since_iso)
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some_and(|(wt,)| wt == "yellow"))
}

/// Returns the user's currently active, non-expired safety flag restriction (real-time expiry check).
pub async fn get_active_restriction(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> FlagAbuseResult<Option<FlagRestrictionRow>> {
    let row: Option<FlagRestrictionRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, user_id, source, moderator_id, reason, trigger_summary, case_id,
            expires_at, lifted_at, lifted_by, lifted_reason, restore_notified, created_at, updated_at
        FROM safety_flag_restrictions
        WHERE guild_id = $1
          AND user_id = $2
          AND lifted_at IS NULL
          AND expires_at > utc_now_iso()
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn count_active_restrictions(pool: &PgPool, guild_id: u64) -> FlagAbuseResult<i64> {
    let (count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM safety_flag_restrictions
        WHERE guild_id = $1
          AND lifted_at IS NULL
          AND expires_at > utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

pub async fn list_restrictions(
    pool: &PgPool,
    guild_id: u64,
    status: Option<&str>,
    user_id: Option<u64>,
    limit: i64,
    offset: i64,
) -> FlagAbuseResult<(Vec<FlagRestrictionRow>, i64)> {
    let status_clean = status
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("active");
    if !matches!(status_clean, "active" | "lifted" | "all") {
        return Err(FlagAbuseError::Validation(
            "status must be 'active', 'lifted', or 'all'.".to_string(),
        ));
    }
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM safety_flag_restrictions
        WHERE guild_id = $1
          AND ($2::bigint IS NULL OR user_id = $2)
          AND (
              $3 = 'all'
              OR ($3 = 'active' AND lifted_at IS NULL AND expires_at > utc_now_iso())
              OR ($3 = 'lifted' AND (lifted_at IS NOT NULL OR expires_at <= utc_now_iso()))
          )
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id.map(|id| id as i64))
    .bind(status_clean)
    .fetch_one(pool)
    .await?;

    let rows: Vec<FlagRestrictionRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, user_id, source, moderator_id, reason, trigger_summary, case_id,
            expires_at, lifted_at, lifted_by, lifted_reason, restore_notified, created_at, updated_at
        FROM safety_flag_restrictions
        WHERE guild_id = $1
          AND ($2::bigint IS NULL OR user_id = $2)
          AND (
              $3 = 'all'
              OR ($3 = 'active' AND lifted_at IS NULL AND expires_at > utc_now_iso())
              OR ($3 = 'lifted' AND (lifted_at IS NOT NULL OR expires_at <= utc_now_iso()))
          )
        ORDER BY
            CASE WHEN lifted_at IS NULL AND expires_at > utc_now_iso() THEN 0 ELSE 1 END,
            created_at DESC,
            id DESC
        LIMIT $4 OFFSET $5
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id.map(|id| id as i64))
    .bind(status_clean)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

pub async fn lift_active_restriction(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    lifted_by: u64,
    lifted_reason: &str,
) -> FlagAbuseResult<Option<FlagRestrictionRow>> {
    let clean_reason = serde_snowflake::truncate_chars(&sanitize_control_chars(lifted_reason), 450);
    let final_reason = if clean_reason.is_empty() {
        "Lifted early by staff".to_string()
    } else {
        clean_reason
    };

    let row: Option<FlagRestrictionRow> = sqlx::query_as(
        r#"
        UPDATE safety_flag_restrictions
        SET lifted_at = utc_now_iso(),
            lifted_by = $3,
            lifted_reason = $4,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND user_id = $2
          AND lifted_at IS NULL
          AND expires_at > utc_now_iso()
        RETURNING
            id, guild_id, user_id, source, moderator_id, reason, trigger_summary, case_id,
            expires_at, lifted_at, lifted_by, lifted_reason, restore_notified, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(lifted_by as i64)
    .bind(&final_reason)
    .fetch_optional(pool)
    .await?;

    Ok(row)
}

/// Atomically claim and mark due expired flag restrictions as lifted (`lifted_by = 0`).
pub async fn claim_expired_restrictions(
    pool: &PgPool,
    guild_id: u64,
) -> FlagAbuseResult<Vec<FlagRestrictionRow>> {
    let rows: Vec<FlagRestrictionRow> = sqlx::query_as(
        r#"
        UPDATE safety_flag_restrictions
        SET lifted_at = utc_now_iso(),
            lifted_by = 0,
            lifted_reason = 'Temporary flag restriction expired automatically',
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND lifted_at IS NULL
          AND expires_at <= utc_now_iso()
        RETURNING
            id, guild_id, user_id, source, moderator_id, reason, trigger_summary, case_id,
            expires_at, lifted_at, lifted_by, lifted_reason, restore_notified, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

pub async fn mark_restore_notified(
    pool: &PgPool,
    guild_id: u64,
    restriction_id: i64,
) -> FlagAbuseResult<()> {
    sqlx::query(
        r#"
        UPDATE safety_flag_restrictions
        SET restore_notified = TRUE, updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(restriction_id)
    .execute(pool)
    .await?;
    Ok(())
}

// ── Abuse Telemetry Events & Detection Queries ──────────────────────────────

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct FlagAbuseEventRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub event_type: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub user_id: Option<i64>,
    pub trigger_flag_id: Option<i64>,
    pub window_count: i64,
    pub distinct_count: i64,
    pub threshold: i64,
    pub summary: String,
    pub auto_restricted: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub alert_message_id: Option<i64>,
    pub created_at: String,
}

pub struct NewFlagAbuseEvent<'a> {
    pub guild_id: u64,
    pub event_type: &'a str,
    pub channel_id: Option<u64>,
    pub user_id: Option<u64>,
    pub trigger_flag_id: Option<i64>,
    pub window_count: i64,
    pub distinct_count: i64,
    pub threshold: i64,
    pub summary: &'a str,
    pub auto_restricted: bool,
}

pub async fn record_abuse_event(
    pool: &PgPool,
    input: &NewFlagAbuseEvent<'_>,
) -> FlagAbuseResult<FlagAbuseEventRow> {
    if !matches!(
        input.event_type,
        EVENT_CHANNEL_VELOCITY
            | EVENT_MEMBER_BURST
            | EVENT_MEMBER_CROSS_CHANNEL
            | EVENT_MEMBER_FALSE_ALARM
    ) {
        return Err(FlagAbuseError::Validation(
            "Invalid safety flag abuse event type.".to_string(),
        ));
    }
    // Enforce reporter anonymity for channel velocity escalations.
    let stored_user_id = if input.event_type == EVENT_CHANNEL_VELOCITY {
        None
    } else {
        input.user_id.map(|id| id as i64)
    };
    let clean_summary =
        serde_snowflake::truncate_chars(&sanitize_control_chars(input.summary), 500);

    let row: FlagAbuseEventRow = sqlx::query_as(
        r#"
        INSERT INTO safety_flag_abuse_events (
            guild_id, event_type, channel_id, user_id, trigger_flag_id,
            window_count, distinct_count, threshold, summary, auto_restricted
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING
            id, guild_id, event_type, channel_id, user_id, trigger_flag_id,
            window_count, distinct_count, threshold, summary, auto_restricted,
            alert_channel_id, alert_message_id, created_at
        "#,
    )
    .bind(input.guild_id as i64)
    .bind(input.event_type)
    .bind(input.channel_id.map(|id| id as i64))
    .bind(stored_user_id)
    .bind(input.trigger_flag_id)
    .bind(input.window_count.max(0))
    .bind(input.distinct_count.max(0))
    .bind(input.threshold.max(0))
    .bind(&clean_summary)
    .bind(input.auto_restricted)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

pub async fn set_abuse_event_alert_message(
    pool: &PgPool,
    guild_id: u64,
    event_id: i64,
    alert_channel_id: u64,
    alert_message_id: u64,
) -> FlagAbuseResult<()> {
    sqlx::query(
        r#"
        UPDATE safety_flag_abuse_events
        SET alert_channel_id = $3, alert_message_id = $4
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(event_id)
    .bind(alert_channel_id as i64)
    .bind(alert_message_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_abuse_events(
    pool: &PgPool,
    guild_id: u64,
    event_type: Option<&str>,
    limit: i64,
    offset: i64,
) -> FlagAbuseResult<(Vec<FlagAbuseEventRow>, i64)> {
    let type_clean = event_type.map(str::trim).filter(|s| !s.is_empty());
    if let Some(et) = type_clean
        && !matches!(
            et,
            EVENT_CHANNEL_VELOCITY
                | EVENT_MEMBER_BURST
                | EVENT_MEMBER_CROSS_CHANNEL
                | EVENT_MEMBER_FALSE_ALARM
        )
    {
        return Err(FlagAbuseError::Validation(
            "Invalid event_type filter.".to_string(),
        ));
    }
    let limit = limit.clamp(1, 200);
    let offset = offset.max(0);

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM safety_flag_abuse_events
        WHERE guild_id = $1
          AND ($2::text IS NULL OR event_type = $2)
        "#,
    )
    .bind(guild_id as i64)
    .bind(type_clean)
    .fetch_one(pool)
    .await?;

    let rows: Vec<FlagAbuseEventRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, event_type, channel_id, user_id, trigger_flag_id,
            window_count, distinct_count, threshold, summary, auto_restricted,
            alert_channel_id, alert_message_id, created_at
        FROM safety_flag_abuse_events
        WHERE guild_id = $1
          AND ($2::text IS NULL OR event_type = $2)
        ORDER BY created_at DESC, id DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(type_clean)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChannelFlagSample {
    pub id: i64,
    pub moderator_id: i64,
    pub warning_type: String,
    pub created_at: String,
}

pub async fn list_recent_channel_flags(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<Vec<ChannelFlagSample>> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows: Vec<ChannelFlagSample> = sqlx::query_as(
        r#"
        SELECT id, moderator_id, warning_type, created_at
        FROM warnings
        WHERE guild_id = $1
          AND channel_id = $2
          AND user_id IS NULL
          AND deleted_at IS NULL
          AND created_at >= $3
        ORDER BY created_at DESC, id DESC
        LIMIT 200
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(&since_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn has_recent_channel_red_flag(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<bool> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let (exists,): (bool,) = sqlx::query_as(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM warnings
            WHERE guild_id = $1
              AND channel_id = $2
              AND user_id IS NULL
              AND deleted_at IS NULL
              AND warning_type = 'red'
              AND created_at >= $3
        )
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(&since_iso)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

pub async fn has_recent_channel_abuse_event(
    pool: &PgPool,
    guild_id: u64,
    event_type: &str,
    channel_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<bool> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let (exists,): (bool,) = sqlx::query_as(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM safety_flag_abuse_events
            WHERE guild_id = $1
              AND event_type = $2
              AND channel_id = $3
              AND created_at >= $4
        )
        "#,
    )
    .bind(guild_id as i64)
    .bind(event_type)
    .bind(channel_id as i64)
    .bind(&since_iso)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

pub async fn get_latest_channel_abuse_event_created_at(
    pool: &PgPool,
    guild_id: u64,
    event_type: &str,
    channel_id: u64,
) -> FlagAbuseResult<Option<DateTime<Utc>>> {
    let row: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT created_at
        FROM safety_flag_abuse_events
        WHERE guild_id = $1
          AND event_type = $2
          AND channel_id = $3
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(event_type)
    .bind(channel_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row.and_then(|(raw,)| {
        DateTime::parse_from_rfc3339(&raw)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    }))
}

pub async fn has_recent_user_abuse_event(
    pool: &PgPool,
    guild_id: u64,
    event_type: &str,
    user_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<bool> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let (exists,): (bool,) = sqlx::query_as(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM safety_flag_abuse_events
            WHERE guild_id = $1
              AND event_type = $2
              AND user_id = $3
              AND created_at >= $4
        )
        "#,
    )
    .bind(guild_id as i64)
    .bind(event_type)
    .bind(user_id as i64)
    .bind(&since_iso)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReporterChannelFlagSample {
    pub id: i64,
    pub channel_id: Option<i64>,
    pub warning_type: String,
    pub created_at: String,
}

pub async fn list_reporter_recent_channel_flags(
    pool: &PgPool,
    guild_id: u64,
    reporter_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<Vec<ReporterChannelFlagSample>> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows: Vec<ReporterChannelFlagSample> = sqlx::query_as(
        r#"
        SELECT id, channel_id, warning_type, created_at
        FROM warnings
        WHERE guild_id = $1
          AND user_id IS NULL
          AND moderator_id = $2
          AND deleted_at IS NULL
          AND created_at >= $3
        ORDER BY created_at ASC, id ASC
        LIMIT 200
        "#,
    )
    .bind(guild_id as i64)
    .bind(reporter_id as i64)
    .bind(&since_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReporterFalseAlarmSample {
    pub id: i64,
    pub channel_id: Option<i64>,
    pub resolved_at: Option<String>,
}

pub async fn list_reporter_recent_false_alarms(
    pool: &PgPool,
    guild_id: u64,
    reporter_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<Vec<ReporterFalseAlarmSample>> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows: Vec<ReporterFalseAlarmSample> = sqlx::query_as(
        r#"
        SELECT id, channel_id, resolved_at
        FROM warnings
        WHERE guild_id = $1
          AND user_id IS NULL
          AND moderator_id = $2
          AND deleted_at IS NULL
          AND resolution_outcome = 'false_alarm'
          AND resolved_at IS NOT NULL
          AND created_at >= $3
        ORDER BY created_at DESC, id DESC
        LIMIT 200
        "#,
    )
    .bind(guild_id as i64)
    .bind(reporter_id as i64)
    .bind(&since_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn count_user_recent_abuse_events(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    since: DateTime<Utc>,
) -> FlagAbuseResult<i64> {
    let since_iso = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let (count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM safety_flag_abuse_events
        WHERE guild_id = $1
          AND user_id = $2
          AND created_at >= $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(&since_iso)
    .fetch_one(pool)
    .await?;
    Ok(count)
}
