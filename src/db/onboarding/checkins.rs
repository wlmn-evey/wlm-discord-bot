use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};

use crate::serde_snowflake;

use super::{OnboardingError, OnboardingResult};

pub const DEFAULT_CHECKIN_DELAYS_HOURS: [i32; 3] = [24, 72, 168];

pub const DEFAULT_CHECKIN_TEMPLATES: [&str; 3] = [
    "Hey there! Checking in after your first day in **{guild_name}** — how are you settling in so far? If anything feels confusing or you want a pointer to a cozy channel, we're happy to help.",
    "Hi again from **{guild_name}**! You've been here a few days now. Have you found channels or topics you enjoy? Feel free to use `/roles` for ping/interest roles, or click below if you'd like a Welcome Wagon host to say hello.",
    "One-week check-in from **{guild_name}**! Just wanted to make sure you feel comfortable here. You can always jump in at your own pace — click below if you'd like any help or want to pause check-in messages.",
];

#[derive(Debug, Clone, FromRow)]
struct CheckinSettingsDbRow {
    guild_id: i64,
    checkin_dms_enabled: bool,
    checkin_delays_hours: String,
    checkin_templates: String,
    falling_off_enabled: bool,
    falling_off_days: i32,
    falling_off_channel_id: Option<i64>,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckinSettings {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub checkin_dms_enabled: bool,
    pub checkin_delays_hours: Vec<i32>,
    pub checkin_templates: Vec<String>,
    pub falling_off_enabled: bool,
    pub falling_off_days: i32,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub falling_off_channel_id: Option<i64>,
    pub updated_at: String,
}

impl CheckinSettings {
    pub fn default_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            checkin_dms_enabled: false,
            checkin_delays_hours: DEFAULT_CHECKIN_DELAYS_HOURS.to_vec(),
            checkin_templates: Vec::new(),
            falling_off_enabled: false,
            falling_off_days: 7,
            falling_off_channel_id: None,
            updated_at: String::new(),
        }
    }

    pub fn render_template(&self, step_index: i32, guild_name: &str) -> String {
        let idx = step_index.saturating_sub(1) as usize;
        let custom = self
            .checkin_templates
            .get(idx)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let base = custom.unwrap_or_else(|| {
            DEFAULT_CHECKIN_TEMPLATES
                .get(idx)
                .copied()
                .unwrap_or(DEFAULT_CHECKIN_TEMPLATES[0])
        });
        base.replace("{guild_name}", guild_name)
    }
}

impl From<CheckinSettingsDbRow> for CheckinSettings {
    fn from(row: CheckinSettingsDbRow) -> Self {
        let delays = serde_json::from_str::<Vec<i32>>(&row.checkin_delays_hours)
            .ok()
            .filter(|v| !v.is_empty() && v.len() <= 3)
            .unwrap_or_else(|| DEFAULT_CHECKIN_DELAYS_HOURS.to_vec());
        let templates = serde_json::from_str::<Vec<String>>(&row.checkin_templates)
            .unwrap_or_default()
            .into_iter()
            .take(3)
            .collect();
        Self {
            guild_id: row.guild_id,
            checkin_dms_enabled: row.checkin_dms_enabled,
            checkin_delays_hours: delays,
            checkin_templates: templates,
            falling_off_enabled: row.falling_off_enabled,
            falling_off_days: row.falling_off_days,
            falling_off_channel_id: row.falling_off_channel_id,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpdateCheckinSettingsInput {
    pub checkin_dms_enabled: bool,
    pub checkin_delays_hours: Vec<i32>,
    pub checkin_templates: Vec<String>,
    pub falling_off_enabled: bool,
    pub falling_off_days: i32,
    pub falling_off_channel_id: Option<u64>,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct CheckinDmRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub step_index: i32,
    pub scheduled_for: String,
    pub status: String,
    pub claimed_at: Option<String>,
    pub sent_at: Option<String>,
    pub member_response: Option<String>,
    pub responded_at: Option<String>,
    pub error_detail: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckinStatsSummary {
    pub pending: i64,
    pub sent: i64,
    pub dm_closed: i64,
    pub opted_out: i64,
    pub cancelled: i64,
    pub failed: i64,
    pub responded_doing_great: i64,
    pub responded_need_help: i64,
    pub responded_paused: i64,
}

pub async fn get_settings(pool: &PgPool, guild_id: u64) -> OnboardingResult<CheckinSettings> {
    let row: Option<CheckinSettingsDbRow> = sqlx::query_as(
        "SELECT guild_id, checkin_dms_enabled, checkin_delays_hours, checkin_templates,
                falling_off_enabled, falling_off_days, falling_off_channel_id, updated_at
         FROM onboarding_checkin_settings
         WHERE guild_id = $1",
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row
        .map(CheckinSettings::from)
        .unwrap_or_else(|| CheckinSettings::default_for(guild_id)))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    input: &UpdateCheckinSettingsInput,
) -> OnboardingResult<CheckinSettings> {
    if input.checkin_delays_hours.is_empty() || input.checkin_delays_hours.len() > 3 {
        return Err(OnboardingError::Validation(
            "Provide between 1 and 3 check-in DM delay intervals (in hours).".into(),
        ));
    }
    let mut prev = 0i32;
    for &h in &input.checkin_delays_hours {
        if !(1..=720).contains(&h) {
            return Err(OnboardingError::Validation(
                "Each check-in delay must be between 1 and 720 hours (30 days).".into(),
            ));
        }
        if h <= prev {
            return Err(OnboardingError::Validation(
                "Check-in delay intervals must be strictly increasing.".into(),
            ));
        }
        prev = h;
    }

    if input.checkin_templates.len() > 3 {
        return Err(OnboardingError::Validation(
            "You can configure at most 3 custom check-in templates.".into(),
        ));
    }
    let cleaned_templates: Vec<String> = input
        .checkin_templates
        .iter()
        .map(|s| s.trim().to_string())
        .collect();
    for tpl in &cleaned_templates {
        if tpl.chars().count() > 1000 {
            return Err(OnboardingError::Validation(
                "Each check-in template must be 1,000 characters or fewer.".into(),
            ));
        }
    }

    if !(1..=60).contains(&input.falling_off_days) {
        return Err(OnboardingError::Validation(
            "Falling-off threshold must be between 1 and 60 days.".into(),
        ));
    }

    let channel_id = match input.falling_off_channel_id {
        None => None,
        Some(0) => {
            return Err(OnboardingError::Validation(
                "Invalid falling-off report channel ID.".into(),
            ));
        }
        Some(v) if v > i64::MAX as u64 => {
            return Err(OnboardingError::Validation(
                "Invalid falling-off report channel ID.".into(),
            ));
        }
        Some(v) => Some(v as i64),
    };

    let delays_json = serde_json::to_string(&input.checkin_delays_hours)
        .map_err(|e| OnboardingError::Validation(e.to_string()))?;
    let templates_json = serde_json::to_string(&cleaned_templates)
        .map_err(|e| OnboardingError::Validation(e.to_string()))?;

    let row: CheckinSettingsDbRow = sqlx::query_as(
        "INSERT INTO onboarding_checkin_settings
            (guild_id, checkin_dms_enabled, checkin_delays_hours, checkin_templates,
             falling_off_enabled, falling_off_days, falling_off_channel_id, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, utc_now_iso())
         ON CONFLICT (guild_id) DO UPDATE SET
             checkin_dms_enabled = EXCLUDED.checkin_dms_enabled,
             checkin_delays_hours = EXCLUDED.checkin_delays_hours,
             checkin_templates = EXCLUDED.checkin_templates,
             falling_off_enabled = EXCLUDED.falling_off_enabled,
             falling_off_days = EXCLUDED.falling_off_days,
             falling_off_channel_id = EXCLUDED.falling_off_channel_id,
             updated_at = utc_now_iso()
         RETURNING guild_id, checkin_dms_enabled, checkin_delays_hours, checkin_templates,
                   falling_off_enabled, falling_off_days, falling_off_channel_id, updated_at",
    )
    .bind(guild_id as i64)
    .bind(input.checkin_dms_enabled)
    .bind(&delays_json)
    .bind(&templates_json)
    .bind(input.falling_off_enabled)
    .bind(input.falling_off_days)
    .bind(channel_id)
    .fetch_one(pool)
    .await?;

    Ok(CheckinSettings::from(row))
}

/// Schedule 1..=3 spaced post-approval check-in DMs idempotently (`ON CONFLICT DO NOTHING`).
pub async fn schedule_member_checkins(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    base_time: DateTime<Utc>,
    delays_hours: &[i32],
) -> OnboardingResult<usize> {
    let mut inserted = 0usize;
    for (idx, &hours) in delays_hours.iter().take(3).enumerate() {
        let step_index = (idx + 1) as i32;
        let due = (base_time + Duration::hours(i64::from(hours.max(1))))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let res = sqlx::query(
            "INSERT INTO onboarding_checkin_dms (guild_id, user_id, step_index, scheduled_for, status)
             VALUES ($1, $2, $3, $4, 'pending')
             ON CONFLICT (guild_id, user_id, step_index) DO NOTHING",
        )
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .bind(step_index)
        .bind(&due)
        .execute(pool)
        .await?;
        if res.rows_affected() > 0 {
            inserted += 1;
        }
    }
    Ok(inserted)
}

/// Reclaim stale `pending` check-in rows whose worker crashed or timed out after claiming them
/// (`claimed_at < stale_before_iso`) so they can be retried cleanly on the next tick.
pub async fn reap_stale_claimed_checkins(
    pool: &PgPool,
    guild_id: u64,
    stale_before_iso: &str,
) -> OnboardingResult<u64> {
    let res = sqlx::query(
        "UPDATE onboarding_checkin_dms
         SET claimed_at = NULL
         WHERE guild_id = $1
           AND status = 'pending'
           AND claimed_at IS NOT NULL
           AND claimed_at < $2",
    )
    .bind(guild_id as i64)
    .bind(stale_before_iso)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Release a claimed `pending` check-in row back to the queue with a deferred `scheduled_for`
/// timestamp after a transient Discord/network error (HTTP 429/5xx).
pub async fn release_checkin_for_retry(
    pool: &PgPool,
    id: i64,
    retry_scheduled_for: &str,
    error_detail: Option<&str>,
) -> OnboardingResult<()> {
    sqlx::query(
        "UPDATE onboarding_checkin_dms
         SET claimed_at = NULL,
             scheduled_for = $2,
             error_detail = $3
         WHERE id = $1 AND status = 'pending'",
    )
    .bind(id)
    .bind(retry_scheduled_for)
    .bind(error_detail)
    .execute(pool)
    .await?;
    Ok(())
}

/// Atomically claim due pending check-in DMs (guarantees at-most-once delivery even across crashes).
pub async fn claim_due_checkins(
    pool: &PgPool,
    guild_id: u64,
    now_iso: &str,
    limit: i64,
) -> OnboardingResult<Vec<CheckinDmRow>> {
    let rows: Vec<CheckinDmRow> = sqlx::query_as(
        "UPDATE onboarding_checkin_dms
         SET claimed_at = utc_now_iso()
         WHERE id IN (
             SELECT id
             FROM onboarding_checkin_dms
             WHERE guild_id = $1
               AND status = 'pending'
               AND claimed_at IS NULL
               AND scheduled_for <= $2
             ORDER BY scheduled_for ASC, id ASC
             LIMIT $3
             FOR UPDATE SKIP LOCKED
         )
         RETURNING id, guild_id, user_id, step_index, scheduled_for, status, claimed_at,
                   sent_at, member_response, responded_at, error_detail, created_at",
    )
    .bind(guild_id as i64)
    .bind(now_iso)
    .bind(limit.clamp(1, 50))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn mark_checkin_sent(pool: &PgPool, id: i64) -> OnboardingResult<()> {
    sqlx::query(
        "UPDATE onboarding_checkin_dms
         SET status = 'sent', sent_at = utc_now_iso(), error_detail = NULL
         WHERE id = $1",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_checkin_terminal(
    pool: &PgPool,
    id: i64,
    status: &str,
    error_detail: Option<&str>,
) -> OnboardingResult<()> {
    sqlx::query(
        "UPDATE onboarding_checkin_dms
         SET status = $2, error_detail = $3
         WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(error_detail)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_checkin_by_id(
    pool: &PgPool,
    guild_id: u64,
    id: i64,
) -> OnboardingResult<Option<CheckinDmRow>> {
    let row: Option<CheckinDmRow> = sqlx::query_as(
        "SELECT id, guild_id, user_id, step_index, scheduled_for, status, claimed_at,
                sent_at, member_response, responded_at, error_detail, created_at
         FROM onboarding_checkin_dms
         WHERE guild_id = $1 AND id = $2",
    )
    .bind(guild_id as i64)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn record_checkin_response(
    pool: &PgPool,
    guild_id: u64,
    id: i64,
    user_id: u64,
    response: &str,
) -> OnboardingResult<Option<CheckinDmRow>> {
    if !matches!(response, "doing_great" | "need_help" | "paused") {
        return Err(OnboardingError::Validation(
            "Invalid check-in response.".into(),
        ));
    }
    let row: Option<CheckinDmRow> = sqlx::query_as(
        "UPDATE onboarding_checkin_dms
         SET member_response = $4,
             responded_at = utc_now_iso()
         WHERE guild_id = $1 AND id = $2 AND user_id = $3 AND member_response IS NULL
         RETURNING id, guild_id, user_id, step_index, scheduled_for, status, claimed_at,
                   sent_at, member_response, responded_at, error_detail, created_at",
    )
    .bind(guild_id as i64)
    .bind(id)
    .bind(user_id as i64)
    .bind(response)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn cancel_pending_checkins_for_user(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    status: &str,
) -> OnboardingResult<u64> {
    let final_status = match status {
        "opted_out" => "opted_out",
        _ => "cancelled",
    };
    let res = sqlx::query(
        "UPDATE onboarding_checkin_dms
         SET status = $3
         WHERE guild_id = $1 AND user_id = $2 AND status = 'pending'",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(final_status)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn list_checkins_for_guild(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
) -> OnboardingResult<Vec<CheckinDmRow>> {
    let rows: Vec<CheckinDmRow> = sqlx::query_as(
        "SELECT id, guild_id, user_id, step_index, scheduled_for, status, claimed_at,
                sent_at, member_response, responded_at, error_detail, created_at
         FROM onboarding_checkin_dms
         WHERE guild_id = $1
         ORDER BY COALESCE(sent_at, scheduled_for) DESC, id DESC
         LIMIT $2",
    )
    .bind(guild_id as i64)
    .bind(limit.clamp(1, 500))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserCheckinSummary {
    pub sent: i64,
    pub pending: i64,
    pub last_response: Option<String>,
}

/// Aggregate check-in telemetry (`sent`, `pending`, and most recent `member_response`) strictly
/// for the specified `user_ids` in `guild_id`, avoiding guild-wide row truncation (`COMM-11`).
pub async fn summarize_checkins_for_users(
    pool: &PgPool,
    guild_id: u64,
    user_ids: &[u64],
) -> OnboardingResult<HashMap<u64, UserCheckinSummary>> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<i64> = user_ids.iter().map(|&u| u as i64).collect();
    let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT user_id, status, member_response
         FROM onboarding_checkin_dms
         WHERE guild_id = $1 AND user_id = ANY($2)
         ORDER BY COALESCE(responded_at, sent_at, scheduled_for) DESC, id DESC",
    )
    .bind(guild_id as i64)
    .bind(&ids)
    .fetch_all(pool)
    .await?;

    let mut out: HashMap<u64, UserCheckinSummary> = HashMap::new();
    for (raw_uid, status, member_response) in rows {
        if let Some(uid) = serde_snowflake::from_db_id(raw_uid).map(|nz| nz.get()) {
            let entry = out.entry(uid).or_default();
            match status.as_str() {
                "sent" => entry.sent += 1,
                "pending" => entry.pending += 1,
                _ => {}
            }
            if entry.last_response.is_none()
                && let Some(resp) = member_response
            {
                entry.last_response = Some(resp);
            }
        }
    }
    Ok(out)
}

pub async fn get_stats_summary(
    pool: &PgPool,
    guild_id: u64,
) -> OnboardingResult<CheckinStatsSummary> {
    #[derive(FromRow)]
    struct CountsRow {
        pending: i64,
        sent: i64,
        dm_closed: i64,
        opted_out: i64,
        cancelled: i64,
        failed: i64,
        responded_doing_great: i64,
        responded_need_help: i64,
        responded_paused: i64,
    }
    let c: CountsRow = sqlx::query_as(
        "SELECT
            COUNT(*) FILTER (WHERE status = 'pending') AS pending,
            COUNT(*) FILTER (WHERE status = 'sent') AS sent,
            COUNT(*) FILTER (WHERE status = 'dm_closed') AS dm_closed,
            COUNT(*) FILTER (WHERE status = 'opted_out') AS opted_out,
            COUNT(*) FILTER (WHERE status = 'cancelled') AS cancelled,
            COUNT(*) FILTER (WHERE status = 'failed') AS failed,
            COUNT(*) FILTER (WHERE member_response = 'doing_great') AS responded_doing_great,
            COUNT(*) FILTER (WHERE member_response = 'need_help') AS responded_need_help,
            COUNT(*) FILTER (WHERE member_response = 'paused') AS responded_paused
         FROM onboarding_checkin_dms
         WHERE guild_id = $1",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(CheckinStatsSummary {
        pending: c.pending,
        sent: c.sent,
        dm_closed: c.dm_closed,
        opted_out: c.opted_out,
        cancelled: c.cancelled,
        failed: c.failed,
        responded_doing_great: c.responded_doing_great,
        responded_need_help: c.responded_need_help,
        responded_paused: c.responded_paused,
    })
}
