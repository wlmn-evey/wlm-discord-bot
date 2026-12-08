use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};

use crate::db::levels::{MAX_USER_XP, XpAdjustment, level_for_total_xp};
use crate::db::privacy::sanitize_control_chars;
use crate::serde_snowflake;

pub const MAX_SOURCE_DAILY_CAP: i64 = 100_000;
pub const DEFAULT_ADMIN_DAILY_AWARD_CAP: i64 = 50_000;
pub const MIN_MULTIPLIER: f64 = 0.1;
pub const MAX_MULTIPLIER: f64 = 10.0;
pub const LEDGER_REASON_MAX_LEN: usize = 300;
pub const GUILD_RESET_TOKEN_TTL_MINS: i64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XpSource {
    Message,
    Voice,
    Reaction,
    AdminAward,
    System,
    Reset,
    UserReset,
}

impl XpSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Voice => "voice",
            Self::Reaction => "reaction",
            Self::AdminAward => "admin_award",
            Self::System => "system",
            Self::Reset => "reset",
            Self::UserReset => "user_reset",
        }
    }

    pub fn from_raw(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "message" => Some(Self::Message),
            "voice" => Some(Self::Voice),
            "reaction" => Some(Self::Reaction),
            "admin_award" => Some(Self::AdminAward),
            "system" => Some(Self::System),
            "reset" => Some(Self::Reset),
            "user_reset" => Some(Self::UserReset),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XpLeaderboardWindow {
    #[default]
    AllTime,
    Days7,
    Days30,
}

impl XpLeaderboardWindow {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllTime => "all_time",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AllTime => "All Time",
            Self::Days7 => "Last 7 Days",
            Self::Days30 => "Last 30 Days",
        }
    }

    pub fn from_raw(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("7d") => Self::Days7,
            Some("30d") => Self::Days30,
            _ => Self::AllTime,
        }
    }

    pub fn cutoff_iso(self, now: DateTime<Utc>) -> Option<String> {
        match self {
            Self::AllTime => None,
            Self::Days7 => Some(
                (now - Duration::days(7))
                    .format("%Y-%m-%dT%H:%M:%SZ")
                    .to_string(),
            ),
            Self::Days30 => Some(
                (now - Duration::days(30))
                    .format("%Y-%m-%dT%H:%M:%SZ")
                    .to_string(),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XpError {
    Validation(String),
    DailyCapExceeded { cap: i64, used: i64, remaining: i64 },
    NotFound(String),
    Database(String),
}

impl std::fmt::Display for XpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) | Self::NotFound(m) | Self::Database(m) => f.write_str(m),
            Self::DailyCapExceeded {
                cap,
                used,
                remaining,
            } => write!(
                f,
                "Daily admin XP award cap ({cap} XP/UTC day) reached for this member (used {used} XP today; {remaining} XP remaining)."
            ),
        }
    }
}

impl std::error::Error for XpError {}

impl From<sqlx::Error> for XpError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type XpResult<T> = Result<T, XpError>;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct XpSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub message_xp_enabled: bool,
    pub message_xp_min: i64,
    pub message_xp_max: i64,
    pub message_cooldown_seconds: i64,
    pub message_min_length: i64,
    pub message_daily_cap: i64,
    pub voice_xp_enabled: bool,
    pub voice_xp_per_interval: i64,
    pub voice_interval_minutes: i64,
    pub voice_daily_cap: i64,
    pub voice_min_channel_members: i64,
    pub reaction_xp_enabled: bool,
    pub reaction_xp_min: i64,
    pub reaction_xp_max: i64,
    pub reaction_cooldown_seconds: i64,
    pub reaction_daily_cap: i64,
    pub admin_daily_award_cap: i64,
    pub excluded_role_ids: String,
    pub updated_at: String,
}

impl XpSettingsRow {
    pub fn defaults_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            message_xp_enabled: true,
            message_xp_min: 15,
            message_xp_max: 25,
            message_cooldown_seconds: 60,
            message_min_length: 1,
            message_daily_cap: 1500,
            voice_xp_enabled: false,
            voice_xp_per_interval: 10,
            voice_interval_minutes: 5,
            voice_daily_cap: 500,
            voice_min_channel_members: 2,
            reaction_xp_enabled: false,
            reaction_xp_min: 2,
            reaction_xp_max: 5,
            reaction_cooldown_seconds: 30,
            reaction_daily_cap: 300,
            admin_daily_award_cap: DEFAULT_ADMIN_DAILY_AWARD_CAP,
            excluded_role_ids: "[]".to_string(),
            updated_at: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        }
    }

    /// Safe opt-in defaults for newly joined non-primary guilds until an admin enables XP.
    pub fn defaults_for_new_guild(guild_id: u64) -> Self {
        let mut row = Self::defaults_for(guild_id);
        row.message_xp_enabled = false;
        row
    }

    pub fn excluded_roles(&self) -> HashSet<u64> {
        serde_json::from_str::<Vec<String>>(&self.excluded_role_ids)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|raw| {
                serde_snowflake::parse_snowflake(&raw)
                    .ok()
                    .map(|nz| nz.get())
            })
            .collect()
    }

    pub fn daily_cap_for(&self, source: XpSource) -> i64 {
        match source {
            XpSource::Message => self.message_daily_cap,
            XpSource::Voice => self.voice_daily_cap,
            XpSource::Reaction => self.reaction_daily_cap,
            XpSource::AdminAward => self.admin_daily_award_cap,
            XpSource::System | XpSource::Reset | XpSource::UserReset => 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpdateXpSettingsInput {
    pub message_xp_enabled: bool,
    pub message_xp_min: i64,
    pub message_xp_max: i64,
    pub message_cooldown_seconds: i64,
    pub message_min_length: i64,
    pub message_daily_cap: i64,
    pub voice_xp_enabled: bool,
    pub voice_xp_per_interval: i64,
    pub voice_interval_minutes: i64,
    pub voice_daily_cap: i64,
    pub voice_min_channel_members: i64,
    pub reaction_xp_enabled: bool,
    pub reaction_xp_min: i64,
    pub reaction_xp_max: i64,
    pub reaction_cooldown_seconds: i64,
    pub reaction_daily_cap: i64,
    pub admin_daily_award_cap: i64,
    pub excluded_role_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct XpRoleMultiplierRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub role_id: i64,
    pub multiplier: f64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct XpLedgerRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub amount: i64,
    pub source: String,
    pub reason: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub actor_id: Option<i64>,
    pub idempotency_key: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WindowLeaderboardRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub period_xp: i64,
    pub total_xp: i64,
    pub level: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MemberDailyXpUsage {
    pub utc_date: String,
    pub message_used: i64,
    pub message_cap: i64,
    pub voice_used: i64,
    pub voice_cap: i64,
    pub reaction_used: i64,
    pub reaction_cap: i64,
    pub admin_used: i64,
    pub admin_cap: i64,
}

#[derive(Debug, Clone)]
pub struct PassiveXpAwardInput<'a> {
    pub guild_id: u64,
    pub user_id: u64,
    pub source: XpSource,
    pub amount: i64,
    pub daily_cap: i64,
    pub cooldown_seconds: Option<i64>,
    pub reason: &'a str,
    pub idempotency_key: Option<&'a str>,
    pub now: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassiveXpAwardOutcome {
    pub awarded: bool,
    pub deduplicated: bool,
    pub capped: bool,
    pub xp_gained: i64,
    pub total_xp: i64,
    pub old_level: i64,
    pub new_level: i64,
}

impl PassiveXpAwardOutcome {
    pub fn leveled_up(&self) -> bool {
        self.awarded && self.new_level > self.old_level
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildResetPreview {
    pub confirmation_token: String,
    pub affected_users: i64,
    pub total_xp: i64,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildResetExecution {
    pub users_reset: i64,
    pub total_xp_cleared: i64,
}

pub fn today_utc_start_iso(now: DateTime<Utc>) -> String {
    now.format("%Y-%m-%dT00:00:00Z").to_string()
}

pub fn sanitize_ledger_reason(raw: &str) -> String {
    serde_snowflake::truncate_chars(&sanitize_control_chars(raw), LEDGER_REASON_MAX_LEN)
}

/// Highest matching role multiplier wins (defaults to `1.0` when no multiplier role matches).
pub fn effective_multiplier_for_roles(
    multipliers: &[XpRoleMultiplierRow],
    member_role_ids: &[u64],
) -> f64 {
    multipliers
        .iter()
        .filter(|m| {
            serde_snowflake::from_db_id(m.role_id)
                .is_some_and(|nz| member_role_ids.contains(&nz.get()))
        })
        .map(|m| m.multiplier)
        .fold(None::<f64>, |acc, cur| {
            Some(match acc {
                Some(prev) => prev.max(cur),
                None => cur,
            })
        })
        .unwrap_or(1.0)
}

/// Apply a positive multiplier to a base XP roll (`>= 1` whenever `base_xp > 0`).
pub fn apply_multiplier(base_xp: i64, multiplier: f64) -> i64 {
    if base_xp <= 0 {
        return 0;
    }
    let scaled =
        ((base_xp as f64) * multiplier.clamp(MIN_MULTIPLIER, MAX_MULTIPLIER)).round() as i64;
    scaled.max(1)
}

pub async fn get_xp_settings(pool: &PgPool, guild_id: u64) -> XpResult<XpSettingsRow> {
    let row: Option<XpSettingsRow> = sqlx::query_as(
        r#"
        SELECT
            guild_id, message_xp_enabled, message_xp_min, message_xp_max,
            message_cooldown_seconds, message_min_length, message_daily_cap,
            voice_xp_enabled, voice_xp_per_interval, voice_interval_minutes,
            voice_daily_cap, voice_min_channel_members,
            reaction_xp_enabled, reaction_xp_min, reaction_xp_max,
            reaction_cooldown_seconds, reaction_daily_cap,
            admin_daily_award_cap, excluded_role_ids, updated_at
        FROM xp_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;
    if let Some(existing) = row {
        return Ok(existing);
    }
    if crate::db::guilds::is_registered_non_primary_guild(pool, guild_id).await {
        return Ok(XpSettingsRow::defaults_for_new_guild(guild_id));
    }
    Ok(XpSettingsRow::defaults_for(guild_id))
}

pub async fn upsert_xp_settings(
    pool: &PgPool,
    guild_id: u64,
    input: &UpdateXpSettingsInput,
) -> XpResult<XpSettingsRow> {
    if !(0..=1000).contains(&input.message_xp_min)
        || !(0..=1000).contains(&input.message_xp_max)
        || input.message_xp_max < input.message_xp_min
    {
        return Err(XpError::Validation(
            "Message XP min/max must be between 0 and 1000 with max >= min.".to_string(),
        ));
    }
    if !(5..=3600).contains(&input.message_cooldown_seconds) {
        return Err(XpError::Validation(
            "Message XP cooldown must be between 5 and 3600 seconds.".to_string(),
        ));
    }
    if !(0..=500).contains(&input.message_min_length) {
        return Err(XpError::Validation(
            "Minimum message length must be between 0 and 500 characters.".to_string(),
        ));
    }
    if !(0..=MAX_SOURCE_DAILY_CAP).contains(&input.message_daily_cap)
        || !(0..=MAX_SOURCE_DAILY_CAP).contains(&input.voice_daily_cap)
        || !(0..=MAX_SOURCE_DAILY_CAP).contains(&input.reaction_daily_cap)
    {
        return Err(XpError::Validation(format!(
            "Per-source daily XP caps must be between 0 (unlimited) and {MAX_SOURCE_DAILY_CAP}."
        )));
    }
    if !(0..=1000).contains(&input.voice_xp_per_interval) {
        return Err(XpError::Validation(
            "Voice XP per interval must be between 0 and 1000.".to_string(),
        ));
    }
    if !(1..=60).contains(&input.voice_interval_minutes) {
        return Err(XpError::Validation(
            "Voice XP interval must be between 1 and 60 minutes.".to_string(),
        ));
    }
    if !(1..=50).contains(&input.voice_min_channel_members) {
        return Err(XpError::Validation(
            "Voice XP minimum channel members must be between 1 and 50.".to_string(),
        ));
    }
    if !(0..=500).contains(&input.reaction_xp_min)
        || !(0..=500).contains(&input.reaction_xp_max)
        || input.reaction_xp_max < input.reaction_xp_min
    {
        return Err(XpError::Validation(
            "Reaction XP min/max must be between 0 and 500 with max >= min.".to_string(),
        ));
    }
    if !(5..=3600).contains(&input.reaction_cooldown_seconds) {
        return Err(XpError::Validation(
            "Reaction XP cooldown must be between 5 and 3600 seconds.".to_string(),
        ));
    }
    if !(100..=1_000_000).contains(&input.admin_daily_award_cap) {
        return Err(XpError::Validation(
            "Admin daily award cap must be between 100 and 1,000,000 XP.".to_string(),
        ));
    }

    let mut clean_roles: Vec<String> = Vec::new();
    for raw in input.excluded_role_ids.iter().take(100) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let nz = serde_snowflake::parse_snowflake(trimmed).map_err(|msg| {
            XpError::Validation(format!("Invalid excluded role ID '{trimmed}': {msg}"))
        })?;
        let s = nz.get().to_string();
        if !clean_roles.contains(&s) {
            clean_roles.push(s);
        }
    }
    clean_roles.sort();
    let roles_json = serde_json::to_string(&clean_roles).unwrap_or_else(|_| "[]".to_string());

    let row: XpSettingsRow = sqlx::query_as(
        r#"
        INSERT INTO xp_settings (
            guild_id, message_xp_enabled, message_xp_min, message_xp_max,
            message_cooldown_seconds, message_min_length, message_daily_cap,
            voice_xp_enabled, voice_xp_per_interval, voice_interval_minutes,
            voice_daily_cap, voice_min_channel_members,
            reaction_xp_enabled, reaction_xp_min, reaction_xp_max,
            reaction_cooldown_seconds, reaction_daily_cap,
            admin_daily_award_cap, excluded_role_ids, updated_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7,
            $8, $9, $10, $11, $12,
            $13, $14, $15, $16, $17,
            $18, $19, utc_now_iso()
        )
        ON CONFLICT (guild_id) DO UPDATE SET
            message_xp_enabled = EXCLUDED.message_xp_enabled,
            message_xp_min = EXCLUDED.message_xp_min,
            message_xp_max = EXCLUDED.message_xp_max,
            message_cooldown_seconds = EXCLUDED.message_cooldown_seconds,
            message_min_length = EXCLUDED.message_min_length,
            message_daily_cap = EXCLUDED.message_daily_cap,
            voice_xp_enabled = EXCLUDED.voice_xp_enabled,
            voice_xp_per_interval = EXCLUDED.voice_xp_per_interval,
            voice_interval_minutes = EXCLUDED.voice_interval_minutes,
            voice_daily_cap = EXCLUDED.voice_daily_cap,
            voice_min_channel_members = EXCLUDED.voice_min_channel_members,
            reaction_xp_enabled = EXCLUDED.reaction_xp_enabled,
            reaction_xp_min = EXCLUDED.reaction_xp_min,
            reaction_xp_max = EXCLUDED.reaction_xp_max,
            reaction_cooldown_seconds = EXCLUDED.reaction_cooldown_seconds,
            reaction_daily_cap = EXCLUDED.reaction_daily_cap,
            admin_daily_award_cap = EXCLUDED.admin_daily_award_cap,
            excluded_role_ids = EXCLUDED.excluded_role_ids,
            updated_at = utc_now_iso()
        RETURNING
            guild_id, message_xp_enabled, message_xp_min, message_xp_max,
            message_cooldown_seconds, message_min_length, message_daily_cap,
            voice_xp_enabled, voice_xp_per_interval, voice_interval_minutes,
            voice_daily_cap, voice_min_channel_members,
            reaction_xp_enabled, reaction_xp_min, reaction_xp_max,
            reaction_cooldown_seconds, reaction_daily_cap,
            admin_daily_award_cap, excluded_role_ids, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(input.message_xp_enabled)
    .bind(input.message_xp_min)
    .bind(input.message_xp_max)
    .bind(input.message_cooldown_seconds)
    .bind(input.message_min_length)
    .bind(input.message_daily_cap)
    .bind(input.voice_xp_enabled)
    .bind(input.voice_xp_per_interval)
    .bind(input.voice_interval_minutes)
    .bind(input.voice_daily_cap)
    .bind(input.voice_min_channel_members)
    .bind(input.reaction_xp_enabled)
    .bind(input.reaction_xp_min)
    .bind(input.reaction_xp_max)
    .bind(input.reaction_cooldown_seconds)
    .bind(input.reaction_daily_cap)
    .bind(input.admin_daily_award_cap)
    .bind(&roles_json)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

pub async fn list_role_multipliers(
    pool: &PgPool,
    guild_id: u64,
) -> XpResult<Vec<XpRoleMultiplierRow>> {
    let rows: Vec<XpRoleMultiplierRow> = sqlx::query_as(
        r#"
        SELECT guild_id, role_id, multiplier, created_at, updated_at
        FROM xp_role_multipliers
        WHERE guild_id = $1
        ORDER BY multiplier DESC, role_id ASC
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn upsert_role_multiplier(
    pool: &PgPool,
    guild_id: u64,
    role_id: u64,
    multiplier: f64,
) -> XpResult<XpRoleMultiplierRow> {
    if !multiplier.is_finite() || !(MIN_MULTIPLIER..=MAX_MULTIPLIER).contains(&multiplier) {
        return Err(XpError::Validation(format!(
            "Role XP multiplier must be between {MIN_MULTIPLIER}x and {MAX_MULTIPLIER}x."
        )));
    }
    let rounded = (multiplier * 100.0).round() / 100.0;
    let row: XpRoleMultiplierRow = sqlx::query_as(
        r#"
        INSERT INTO xp_role_multipliers (guild_id, role_id, multiplier, updated_at)
        VALUES ($1, $2, $3, utc_now_iso())
        ON CONFLICT (guild_id, role_id) DO UPDATE SET
            multiplier = EXCLUDED.multiplier,
            updated_at = utc_now_iso()
        RETURNING guild_id, role_id, multiplier, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(role_id as i64)
    .bind(rounded)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn delete_role_multiplier(pool: &PgPool, guild_id: u64, role_id: u64) -> XpResult<bool> {
    let res = sqlx::query("DELETE FROM xp_role_multipliers WHERE guild_id = $1 AND role_id = $2")
        .bind(guild_id as i64)
        .bind(role_id as i64)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

/// Insert an entry into the append-only `xp_ledger` inside an existing transaction.
/// Returns `Ok(Some(id))` on insert, or `Ok(None)` if `idempotency_key` already existed.
#[allow(clippy::too_many_arguments)]
pub async fn insert_ledger_entry_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    user_id: u64,
    amount: i64,
    source: XpSource,
    reason: &str,
    actor_id: Option<u64>,
    idempotency_key: Option<&str>,
    created_at_iso: &str,
) -> sqlx::Result<Option<i64>> {
    let clean_reason = sanitize_ledger_reason(reason);
    let clean_key = idempotency_key.map(str::trim).filter(|s| !s.is_empty());
    let inserted: Option<(i64,)> = sqlx::query_as(
        r#"
        INSERT INTO xp_ledger (
            guild_id, user_id, amount, source, reason, actor_id, idempotency_key, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ON CONFLICT (idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(amount)
    .bind(source.as_str())
    .bind(&clean_reason)
    .bind(actor_id.map(|id| id as i64))
    .bind(clean_key)
    .bind(created_at_iso)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(inserted.map(|(id,)| id))
}

async fn sum_source_xp_today_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    user_id: u64,
    source: XpSource,
    today_start_iso: &str,
) -> sqlx::Result<i64> {
    let (sum,): (i64,) = sqlx::query_as(
        r#"
        SELECT COALESCE(SUM(amount), 0)::bigint
        FROM xp_ledger
        WHERE guild_id = $1
          AND user_id = $2
          AND source = $3
          AND amount > 0
          AND created_at >= $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(source.as_str())
    .bind(today_start_iso)
    .fetch_one(&mut **tx)
    .await?;
    Ok(sum)
}

async fn lock_guild_xp_writes_shared_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock_shared(hashtext('xp_guild_reset'), hashtext($1::text))",
    )
    .bind(guild_id as i64)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn lock_guild_xp_writes_exclusive_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('xp_guild_reset'), hashtext($1::text))")
        .bind(guild_id as i64)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Atomically award passive XP (`message`, `voice`, or `reaction`), enforcing optional cooldown,
/// UTC per-source daily cap, and `idempotency_key` deduplication inside one locked transaction.
pub async fn award_passive_xp(
    pool: &PgPool,
    input: &PassiveXpAwardInput<'_>,
) -> XpResult<PassiveXpAwardOutcome> {
    let mut tx = pool.begin().await?;
    lock_guild_xp_writes_shared_in_tx(&mut tx, input.guild_id).await?;
    sqlx::query(
        "INSERT INTO users (user_id, guild_id) VALUES ($1, $2) ON CONFLICT (user_id, guild_id) DO NOTHING",
    )
    .bind(input.user_id as i64)
    .bind(input.guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (current_xp, current_level, last_xp_at): (i64, i64, Option<String>) = sqlx::query_as(
        "SELECT xp, level, last_xp_at FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(input.user_id as i64)
    .bind(input.guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if let Some(cd_secs) = input.cooldown_seconds
        && cd_secs > 0
    {
        let within_cooldown = if input.source == XpSource::Message {
            last_xp_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|last_dt| {
                    input.now.signed_duration_since(last_dt.with_timezone(&Utc))
                        < Duration::seconds(cd_secs)
                })
        } else {
            // Enforce per-source cooldown atomically under the `users FOR UPDATE` row lock
            // (eliminates TOCTOU bursts for Reaction / Voice XP).
            let last_source_ts: Option<(String,)> = sqlx::query_as(
                r#"
                SELECT created_at
                FROM xp_ledger
                WHERE guild_id = $1 AND user_id = $2 AND source = $3
                ORDER BY created_at DESC, id DESC
                LIMIT 1
                "#,
            )
            .bind(input.guild_id as i64)
            .bind(input.user_id as i64)
            .bind(input.source.as_str())
            .fetch_optional(&mut *tx)
            .await?;

            last_source_ts
                .and_then(|(s,)| DateTime::parse_from_rfc3339(&s).ok())
                .is_some_and(|last_dt| {
                    input.now.signed_duration_since(last_dt.with_timezone(&Utc))
                        < Duration::seconds(cd_secs)
                })
        };

        if within_cooldown {
            tx.commit().await?;
            return Ok(PassiveXpAwardOutcome {
                awarded: false,
                deduplicated: false,
                capped: false,
                xp_gained: 0,
                total_xp: current_xp,
                old_level: current_level,
                new_level: current_level,
            });
        }
    }

    if input.amount <= 0 {
        tx.commit().await?;
        return Ok(PassiveXpAwardOutcome {
            awarded: false,
            deduplicated: false,
            capped: false,
            xp_gained: 0,
            total_xp: current_xp,
            old_level: current_level,
            new_level: current_level,
        });
    }

    let today_start = today_utc_start_iso(input.now);
    let mut effective_gain = input.amount;
    let mut capped = false;
    if input.daily_cap > 0 {
        let used_today = sum_source_xp_today_in_tx(
            &mut tx,
            input.guild_id,
            input.user_id,
            input.source,
            &today_start,
        )
        .await?;
        let remaining = input.daily_cap.saturating_sub(used_today).max(0);
        if remaining == 0 {
            tx.commit().await?;
            return Ok(PassiveXpAwardOutcome {
                awarded: false,
                deduplicated: false,
                capped: true,
                xp_gained: 0,
                total_xp: current_xp,
                old_level: current_level,
                new_level: current_level,
            });
        }
        if effective_gain > remaining {
            effective_gain = remaining;
            capped = true;
        }
    }

    // Clamp against `MAX_USER_XP` BEFORE inserting into `xp_ledger` so capped users never
    // accumulate phantom positive ledger rows that drift from `users.xp`.
    let new_xp = current_xp
        .saturating_add(effective_gain)
        .clamp(0, MAX_USER_XP);
    let actual_gain = new_xp - current_xp;
    if actual_gain <= 0 {
        tx.commit().await?;
        return Ok(PassiveXpAwardOutcome {
            awarded: false,
            deduplicated: false,
            capped: true,
            xp_gained: 0,
            total_xp: current_xp,
            old_level: current_level,
            new_level: current_level,
        });
    }
    if actual_gain < effective_gain {
        capped = true;
    }
    effective_gain = actual_gain;

    let now_iso = input.now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let inserted = insert_ledger_entry_in_tx(
        &mut tx,
        input.guild_id,
        input.user_id,
        effective_gain,
        input.source,
        input.reason,
        None,
        input.idempotency_key,
        &now_iso,
    )
    .await?;

    if inserted.is_none() {
        tx.commit().await?;
        return Ok(PassiveXpAwardOutcome {
            awarded: false,
            deduplicated: true,
            capped: false,
            xp_gained: 0,
            total_xp: current_xp,
            old_level: current_level,
            new_level: current_level,
        });
    }

    let new_level = level_for_total_xp(new_xp);

    if input.source == XpSource::Message {
        sqlx::query(
            r#"
            UPDATE users
            SET xp = $1,
                level = $2,
                last_xp_at = $3,
                updated_at = utc_now_iso()
            WHERE user_id = $4 AND guild_id = $5
            "#,
        )
        .bind(new_xp)
        .bind(new_level)
        .bind(&now_iso)
        .bind(input.user_id as i64)
        .bind(input.guild_id as i64)
        .execute(&mut *tx)
        .await?;
    } else {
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
        .bind(input.user_id as i64)
        .bind(input.guild_id as i64)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(PassiveXpAwardOutcome {
        awarded: true,
        deduplicated: false,
        capped,
        xp_gained: effective_gain,
        total_xp: new_xp,
        old_level: current_level,
        new_level,
    })
}

/// Atomically adjust a member's XP by an admin (`delta` may be positive or negative),
/// enforcing the guild's per-member UTC daily positive `admin_award` cap (default 50,000 XP)
/// and appending an immutable `xp_ledger` entry with the acting admin ID.
pub async fn admin_adjust_xp_audited(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    actor_id: u64,
    delta: i64,
    reason: &str,
    now: DateTime<Utc>,
) -> XpResult<XpAdjustment> {
    let settings = get_xp_settings(pool, guild_id).await?;
    let mut tx = pool.begin().await?;
    lock_guild_xp_writes_shared_in_tx(&mut tx, guild_id).await?;
    sqlx::query(
        "INSERT INTO users (user_id, guild_id) VALUES ($1, $2) ON CONFLICT (user_id, guild_id) DO NOTHING",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (old_xp, old_level): (i64, i64) = sqlx::query_as(
        "SELECT xp, level FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let new_xp = old_xp.saturating_add(delta).clamp(0, MAX_USER_XP);
    let effective_delta = new_xp - old_xp;

    if effective_delta > 0 {
        let today_start = today_utc_start_iso(now);
        let used_today = sum_source_xp_today_in_tx(
            &mut tx,
            guild_id,
            user_id,
            XpSource::AdminAward,
            &today_start,
        )
        .await?;
        let cap = settings.admin_daily_award_cap;
        if used_today.saturating_add(effective_delta) > cap {
            tx.rollback().await?;
            return Err(XpError::DailyCapExceeded {
                cap,
                used: used_today,
                remaining: cap.saturating_sub(used_today).max(0),
            });
        }
    }

    let new_level = level_for_total_xp(new_xp);
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    if effective_delta != 0 {
        let ledger_reason = format_admin_ledger_reason(reason);
        insert_ledger_entry_in_tx(
            &mut tx,
            guild_id,
            user_id,
            effective_delta,
            XpSource::AdminAward,
            &ledger_reason,
            Some(actor_id),
            None,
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
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(XpAdjustment {
        old_xp,
        new_xp,
        old_level,
        new_level,
    })
}

/// Atomically set a member's exact XP by an admin, enforcing the per-member UTC daily positive
/// `admin_award` cap on any net increase and appending an immutable `xp_ledger` entry.
pub async fn admin_set_xp_audited(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    actor_id: u64,
    target_xp: i64,
    reason: &str,
    now: DateTime<Utc>,
) -> XpResult<XpAdjustment> {
    let settings = get_xp_settings(pool, guild_id).await?;
    let mut tx = pool.begin().await?;
    lock_guild_xp_writes_shared_in_tx(&mut tx, guild_id).await?;
    sqlx::query(
        "INSERT INTO users (user_id, guild_id) VALUES ($1, $2) ON CONFLICT (user_id, guild_id) DO NOTHING",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (old_xp, old_level): (i64, i64) = sqlx::query_as(
        "SELECT xp, level FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let new_xp = target_xp.clamp(0, MAX_USER_XP);
    let effective_delta = new_xp - old_xp;

    if effective_delta > 0 {
        let today_start = today_utc_start_iso(now);
        let used_today = sum_source_xp_today_in_tx(
            &mut tx,
            guild_id,
            user_id,
            XpSource::AdminAward,
            &today_start,
        )
        .await?;
        let cap = settings.admin_daily_award_cap;
        if used_today.saturating_add(effective_delta) > cap {
            tx.rollback().await?;
            return Err(XpError::DailyCapExceeded {
                cap,
                used: used_today,
                remaining: cap.saturating_sub(used_today).max(0),
            });
        }
    }

    let new_level = level_for_total_xp(new_xp);
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    if effective_delta != 0 {
        let ledger_reason = format_admin_ledger_reason(reason);
        insert_ledger_entry_in_tx(
            &mut tx,
            guild_id,
            user_id,
            effective_delta,
            XpSource::AdminAward,
            &ledger_reason,
            Some(actor_id),
            None,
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
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(XpAdjustment {
        old_xp,
        new_xp,
        old_level,
        new_level,
    })
}

/// Atomically reset a single member's XP back to 0 (Level 1) and record a per-user
/// `'user_reset'` ledger watermark so their 7d/30d windowed leaderboards and daily activity
/// buckets start cleanly from 0 without affecting any other guild member.
pub async fn admin_reset_user_xp_audited(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    actor_id: u64,
    reason: &str,
    now: DateTime<Utc>,
) -> XpResult<XpAdjustment> {
    let mut tx = pool.begin().await?;
    lock_guild_xp_writes_shared_in_tx(&mut tx, guild_id).await?;
    sqlx::query(
        "INSERT INTO users (user_id, guild_id) VALUES ($1, $2) ON CONFLICT (user_id, guild_id) DO NOTHING",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (old_xp, old_level): (i64, i64) = sqlx::query_as(
        "SELECT xp, level FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let ledger_reason = if reason.trim().is_empty() {
        "Admin member XP reset".to_string()
    } else {
        format_admin_ledger_reason(reason)
    };
    insert_ledger_entry_in_tx(
        &mut tx,
        guild_id,
        user_id,
        old_xp.saturating_neg(),
        XpSource::UserReset,
        &ledger_reason,
        Some(actor_id),
        None,
        &now_iso,
    )
    .await?;

    sqlx::query(
        r#"
        UPDATE users
        SET xp = 0,
            level = 1,
            updated_at = utc_now_iso()
        WHERE user_id = $1 AND guild_id = $2
        "#,
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(XpAdjustment {
        old_xp,
        new_xp: 0,
        old_level,
        new_level: 1,
    })
}

/// Atomically award system XP (e.g., Goose blessings) with an immutable `'system'` ledger row.
pub async fn award_system_xp(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    amount: i64,
    reason: &str,
    idempotency_key: Option<&str>,
) -> XpResult<XpAdjustment> {
    let mut tx = pool.begin().await?;
    lock_guild_xp_writes_shared_in_tx(&mut tx, guild_id).await?;
    sqlx::query(
        "INSERT INTO users (user_id, guild_id) VALUES ($1, $2) ON CONFLICT (user_id, guild_id) DO NOTHING",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (old_xp, old_level): (i64, i64) = sqlx::query_as(
        "SELECT xp, level FROM users WHERE user_id = $1 AND guild_id = $2 FOR UPDATE",
    )
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if amount <= 0 {
        tx.commit().await?;
        return Ok(XpAdjustment {
            old_xp,
            new_xp: old_xp,
            old_level,
            new_level: old_level,
        });
    }

    let new_xp = old_xp.saturating_add(amount).clamp(0, MAX_USER_XP);
    let effective_gain = new_xp - old_xp;
    if effective_gain <= 0 {
        tx.commit().await?;
        return Ok(XpAdjustment {
            old_xp,
            new_xp: old_xp,
            old_level,
            new_level: old_level,
        });
    }

    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let inserted = insert_ledger_entry_in_tx(
        &mut tx,
        guild_id,
        user_id,
        effective_gain,
        XpSource::System,
        reason,
        None,
        idempotency_key,
        &now_iso,
    )
    .await?;
    if inserted.is_none() {
        tx.commit().await?;
        return Ok(XpAdjustment {
            old_xp,
            new_xp: old_xp,
            old_level,
            new_level: old_level,
        });
    }

    let new_level = level_for_total_xp(new_xp);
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
    .bind(user_id as i64)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(XpAdjustment {
        old_xp,
        new_xp,
        old_level,
        new_level,
    })
}

fn format_admin_ledger_reason(reason: &str) -> String {
    let clean = sanitize_ledger_reason(reason);
    if clean.is_empty() {
        "Manual XP adjustment".to_string()
    } else {
        clean
    }
}

/// Paginated guild XP leaderboard supporting `all_time`, `7d`, and `30d` time windows.
pub async fn get_leaderboard_window(
    pool: &PgPool,
    guild_id: u64,
    window: XpLeaderboardWindow,
    limit: i64,
    offset: i64,
    now: DateTime<Utc>,
) -> XpResult<Vec<WindowLeaderboardRow>> {
    // Allow up to 501 rows so CSV exports requesting `XP_CSV_MAX_ROWS + 1` (501) can accurately
    // detect truncation and set `X-WLM-Truncated: true`.
    let clamped_limit = limit.clamp(1, 501);
    let clamped_offset = offset.clamp(0, 100_000);

    match window.cutoff_iso(now) {
        None => {
            let rows: Vec<WindowLeaderboardRow> = sqlx::query_as(
                r#"
                SELECT user_id, xp AS period_xp, xp AS total_xp, level
                FROM users
                WHERE guild_id = $1 AND xp > 0
                ORDER BY xp DESC, user_id ASC
                LIMIT $2 OFFSET $3
                "#,
            )
            .bind(guild_id as i64)
            .bind(clamped_limit)
            .bind(clamped_offset)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        }
        Some(cutoff) => {
            let rows: Vec<WindowLeaderboardRow> = sqlx::query_as(
                r#"
                WITH guild_reset AS (
                    SELECT COALESCE(MAX(r.id), 0)::bigint AS max_id
                    FROM xp_ledger r
                    WHERE r.guild_id = $1 AND r.source = 'reset'
                ),
                user_resets AS (
                    SELECT ur.user_id, MAX(ur.id)::bigint AS max_id
                    FROM xp_ledger ur
                    WHERE ur.guild_id = $1 AND ur.source = 'user_reset'
                    GROUP BY ur.user_id
                )
                SELECT
                    l.user_id,
                    SUM(l.amount)::bigint AS period_xp,
                    COALESCE(u.xp, 0)::bigint AS total_xp,
                    COALESCE(u.level, 1)::bigint AS level
                FROM xp_ledger l
                CROSS JOIN guild_reset gr
                LEFT JOIN user_resets ur
                  ON ur.user_id = l.user_id
                LEFT JOIN users u
                  ON u.guild_id = l.guild_id AND u.user_id = l.user_id
                WHERE l.guild_id = $1
                  AND l.source <> 'reset'
                  AND l.source <> 'user_reset'
                  AND l.created_at >= $2
                  AND l.id > GREATEST(gr.max_id, COALESCE(ur.max_id, 0))
                GROUP BY l.user_id, u.xp, u.level
                HAVING SUM(l.amount) > 0
                ORDER BY SUM(l.amount) DESC, l.user_id ASC
                LIMIT $3 OFFSET $4
                "#,
            )
            .bind(guild_id as i64)
            .bind(&cutoff)
            .bind(clamped_limit)
            .bind(clamped_offset)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        }
    }
}

pub async fn count_ranked_users_window(
    pool: &PgPool,
    guild_id: u64,
    window: XpLeaderboardWindow,
    now: DateTime<Utc>,
) -> XpResult<i64> {
    match window.cutoff_iso(now) {
        None => {
            let (count,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM users WHERE guild_id = $1 AND xp > 0")
                    .bind(guild_id as i64)
                    .fetch_one(pool)
                    .await?;
            Ok(count)
        }
        Some(cutoff) => {
            let (count,): (i64,) = sqlx::query_as(
                r#"
                WITH guild_reset AS (
                    SELECT COALESCE(MAX(r.id), 0)::bigint AS max_id
                    FROM xp_ledger r
                    WHERE r.guild_id = $1 AND r.source = 'reset'
                ),
                user_resets AS (
                    SELECT ur.user_id, MAX(ur.id)::bigint AS max_id
                    FROM xp_ledger ur
                    WHERE ur.guild_id = $1 AND ur.source = 'user_reset'
                    GROUP BY ur.user_id
                )
                SELECT COUNT(*)::bigint
                FROM (
                    SELECT l.user_id
                    FROM xp_ledger l
                    CROSS JOIN guild_reset gr
                    LEFT JOIN user_resets ur
                      ON ur.user_id = l.user_id
                    WHERE l.guild_id = $1
                      AND l.source <> 'reset'
                      AND l.source <> 'user_reset'
                      AND l.created_at >= $2
                      AND l.id > GREATEST(gr.max_id, COALESCE(ur.max_id, 0))
                    GROUP BY l.user_id
                    HAVING SUM(l.amount) > 0
                ) ranked
                "#,
            )
            .bind(guild_id as i64)
            .bind(&cutoff)
            .fetch_one(pool)
            .await?;
            Ok(count)
        }
    }
}

pub async fn get_user_rank_window(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    window: XpLeaderboardWindow,
    now: DateTime<Utc>,
) -> XpResult<Option<(i64, i64)>> {
    match window.cutoff_iso(now) {
        None => {
            let row: Option<(i64,)> =
                sqlx::query_as("SELECT xp FROM users WHERE guild_id = $1 AND user_id = $2")
                    .bind(guild_id as i64)
                    .bind(user_id as i64)
                    .fetch_optional(pool)
                    .await?;
            let Some((xp,)) = row.filter(|(x,)| *x > 0) else {
                return Ok(None);
            };
            let (higher,): (i64,) = sqlx::query_as(
                "SELECT COUNT(*) FROM users WHERE guild_id = $1 AND xp > 0 AND (xp > $2 OR (xp = $2 AND user_id < $3))",
            )
            .bind(guild_id as i64)
            .bind(xp)
            .bind(user_id as i64)
            .fetch_one(pool)
            .await?;
            Ok(Some((higher + 1, xp)))
        }
        Some(cutoff) => {
            let (my_period_xp,): (i64,) = sqlx::query_as(
                r#"
                SELECT COALESCE(SUM(amount), 0)::bigint
                FROM xp_ledger
                WHERE guild_id = $1
                  AND user_id = $2
                  AND source <> 'reset'
                  AND source <> 'user_reset'
                  AND created_at >= $3
                  AND id > COALESCE(
                      (
                          SELECT MAX(r.id)
                          FROM xp_ledger r
                          WHERE r.guild_id = $1
                            AND (r.source = 'reset' OR (r.source = 'user_reset' AND r.user_id = $2))
                      ),
                      0
                  )
                "#,
            )
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .bind(&cutoff)
            .fetch_one(pool)
            .await?;
            if my_period_xp <= 0 {
                return Ok(None);
            }
            let (higher,): (i64,) = sqlx::query_as(
                r#"
                WITH guild_reset AS (
                    SELECT COALESCE(MAX(r.id), 0)::bigint AS max_id
                    FROM xp_ledger r
                    WHERE r.guild_id = $1 AND r.source = 'reset'
                ),
                user_resets AS (
                    SELECT ur.user_id, MAX(ur.id)::bigint AS max_id
                    FROM xp_ledger ur
                    WHERE ur.guild_id = $1 AND ur.source = 'user_reset'
                    GROUP BY ur.user_id
                )
                SELECT COUNT(*)::bigint
                FROM (
                    SELECT l.user_id, SUM(l.amount)::bigint AS total
                    FROM xp_ledger l
                    CROSS JOIN guild_reset gr
                    LEFT JOIN user_resets ur
                      ON ur.user_id = l.user_id
                    WHERE l.guild_id = $1
                      AND l.source <> 'reset'
                      AND l.source <> 'user_reset'
                      AND l.created_at >= $2
                      AND l.id > GREATEST(gr.max_id, COALESCE(ur.max_id, 0))
                    GROUP BY l.user_id
                    HAVING SUM(l.amount) > 0
                ) t
                WHERE t.total > $3 OR (t.total = $3 AND t.user_id < $4)
                "#,
            )
            .bind(guild_id as i64)
            .bind(&cutoff)
            .bind(my_period_xp)
            .bind(user_id as i64)
            .fetch_one(pool)
            .await?;
            Ok(Some((higher + 1, my_period_xp)))
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UserDailyXpBucket {
    pub date: String,
    pub total_xp: i64,
    pub message_xp: i64,
    pub voice_xp: i64,
    pub reaction_xp: i64,
    pub bonus_xp: i64,
}

/// Return `days` consecutive UTC calendar-day XP buckets ending on `now` for a guild member,
/// grouped by source (`message`, `voice`, `reaction`, and `admin_award`/`system` as `bonus_xp`).
/// Respects both guild-wide (`'reset'`) and per-user (`'user_reset'`) reset markers in `xp_ledger`.
pub async fn list_user_daily_xp_buckets(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    days: i64,
    now: DateTime<Utc>,
) -> XpResult<Vec<UserDailyXpBucket>> {
    let clamped_days = days.clamp(1, 90);
    let end_date = now.date_naive();
    let start_date = end_date - Duration::days(clamped_days - 1);
    let cutoff = format!("{}T00:00:00Z", start_date.format("%Y-%m-%d"));

    let rows: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(
        r#"
        SELECT
            SUBSTRING(created_at FROM 1 FOR 10) AS day_key,
            COALESCE(SUM(CASE WHEN source = 'message' THEN amount ELSE 0 END), 0)::BIGINT AS message_xp,
            COALESCE(SUM(CASE WHEN source = 'voice' THEN amount ELSE 0 END), 0)::BIGINT AS voice_xp,
            COALESCE(SUM(CASE WHEN source = 'reaction' THEN amount ELSE 0 END), 0)::BIGINT AS reaction_xp,
            COALESCE(SUM(CASE WHEN source IN ('admin_award', 'system') THEN amount ELSE 0 END), 0)::BIGINT AS bonus_xp,
            COALESCE(SUM(amount), 0)::BIGINT AS total_xp
        FROM xp_ledger
        WHERE guild_id = $1
          AND user_id = $2
          AND source <> 'reset'
          AND source <> 'user_reset'
          AND created_at >= $3
          AND id > COALESCE(
              (
                  SELECT MAX(r.id)
                  FROM xp_ledger r
                  WHERE r.guild_id = $1
                    AND (r.source = 'reset' OR (r.source = 'user_reset' AND r.user_id = $2))
              ),
              0
          )
        GROUP BY day_key
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(&cutoff)
    .fetch_all(pool)
    .await?;

    let mut by_day: HashMap<String, (i64, i64, i64, i64, i64)> = HashMap::with_capacity(rows.len());
    for (day_key, msg, voice, react, bonus, total) in rows {
        by_day.insert(day_key, (msg, voice, react, bonus, total));
    }

    let mut out = Vec::with_capacity(clamped_days as usize);
    for offset in 0..clamped_days {
        let day = start_date + Duration::days(offset);
        let date = day.format("%Y-%m-%d").to_string();
        let (message_xp, voice_xp, reaction_xp, bonus_xp, total_xp) =
            by_day.get(&date).copied().unwrap_or((0, 0, 0, 0, 0));
        out.push(UserDailyXpBucket {
            date,
            total_xp,
            message_xp,
            voice_xp,
            reaction_xp,
            bonus_xp,
        });
    }

    Ok(out)
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct PublicLeaderboardSettingsRow {
    #[serde(serialize_with = "crate::serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub enabled: bool,
    pub show_xp: bool,
    pub show_tomato: bool,
    pub updated_at: String,
}

impl PublicLeaderboardSettingsRow {
    pub fn default_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            enabled: false,
            show_xp: true,
            show_tomato: true,
            updated_at: String::new(),
        }
    }
}

pub async fn get_public_leaderboard_settings(
    pool: &PgPool,
    guild_id: u64,
) -> XpResult<PublicLeaderboardSettingsRow> {
    let row: Option<PublicLeaderboardSettingsRow> = sqlx::query_as(
        "SELECT guild_id, enabled, show_xp, show_tomato, updated_at
         FROM public_leaderboard_settings
         WHERE guild_id = $1",
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row.unwrap_or_else(|| PublicLeaderboardSettingsRow::default_for(guild_id)))
}

pub async fn upsert_public_leaderboard_settings(
    pool: &PgPool,
    guild_id: u64,
    enabled: bool,
    show_xp: bool,
    show_tomato: bool,
) -> XpResult<PublicLeaderboardSettingsRow> {
    let row: PublicLeaderboardSettingsRow = sqlx::query_as(
        "INSERT INTO public_leaderboard_settings (guild_id, enabled, show_xp, show_tomato, updated_at)
         VALUES ($1, $2, $3, $4, utc_now_iso())
         ON CONFLICT (guild_id) DO UPDATE SET
             enabled = EXCLUDED.enabled,
             show_xp = EXCLUDED.show_xp,
             show_tomato = EXCLUDED.show_tomato,
             updated_at = utc_now_iso()
         RETURNING guild_id, enabled, show_xp, show_tomato, updated_at",
    )
    .bind(guild_id as i64)
    .bind(enabled)
    .bind(show_xp)
    .bind(show_tomato)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn list_public_leaderboard_enabled_settings(
    pool: &PgPool,
) -> XpResult<Vec<PublicLeaderboardSettingsRow>> {
    let rows: Vec<PublicLeaderboardSettingsRow> = sqlx::query_as(
        "SELECT guild_id, enabled, show_xp, show_tomato, updated_at
         FROM public_leaderboard_settings
         WHERE enabled = TRUE
         ORDER BY guild_id ASC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Privacy-filtered paginated public XP leaderboard excluding any member with an active
/// `xp_tracking` processing restriction in `privacy_scope_key`.
pub async fn get_public_leaderboard_window(
    pool: &PgPool,
    guild_id: u64,
    privacy_scope_key: &str,
    window: XpLeaderboardWindow,
    limit: i64,
    offset: i64,
    now: DateTime<Utc>,
) -> XpResult<Vec<WindowLeaderboardRow>> {
    let clamped_limit = limit.clamp(1, 100);
    let clamped_offset = offset.clamp(0, 100_000);

    match window.cutoff_iso(now) {
        None => {
            let rows: Vec<WindowLeaderboardRow> = sqlx::query_as(
                r#"
                SELECT u.user_id, u.xp AS period_xp, u.xp AS total_xp, u.level
                FROM users u
                WHERE u.guild_id = $1
                  AND u.xp > 0
                  AND NOT EXISTS (
                      SELECT 1 FROM processing_restrictions pr
                      WHERE pr.scope_key = $2
                        AND pr.user_id = u.user_id
                        AND pr.restriction_type = 'xp_tracking'
                        AND pr.lifted_at IS NULL
                  )
                ORDER BY u.xp DESC, u.user_id ASC
                LIMIT $3 OFFSET $4
                "#,
            )
            .bind(guild_id as i64)
            .bind(privacy_scope_key)
            .bind(clamped_limit)
            .bind(clamped_offset)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        }
        Some(cutoff) => {
            let rows: Vec<WindowLeaderboardRow> = sqlx::query_as(
                r#"
                WITH guild_reset AS (
                    SELECT COALESCE(MAX(r.id), 0)::bigint AS max_id
                    FROM xp_ledger r
                    WHERE r.guild_id = $1 AND r.source = 'reset'
                ),
                user_resets AS (
                    SELECT ur.user_id, MAX(ur.id)::bigint AS max_id
                    FROM xp_ledger ur
                    WHERE ur.guild_id = $1 AND ur.source = 'user_reset'
                    GROUP BY ur.user_id
                )
                SELECT
                    l.user_id,
                    SUM(l.amount)::bigint AS period_xp,
                    COALESCE(u.xp, 0)::bigint AS total_xp,
                    COALESCE(u.level, 1)::bigint AS level
                FROM xp_ledger l
                CROSS JOIN guild_reset gr
                LEFT JOIN user_resets ur
                  ON ur.user_id = l.user_id
                LEFT JOIN users u
                  ON u.guild_id = l.guild_id AND u.user_id = l.user_id
                WHERE l.guild_id = $1
                  AND l.source <> 'reset'
                  AND l.source <> 'user_reset'
                  AND l.created_at >= $2
                  AND l.id > GREATEST(gr.max_id, COALESCE(ur.max_id, 0))
                  AND NOT EXISTS (
                      SELECT 1 FROM processing_restrictions pr
                      WHERE pr.scope_key = $3
                        AND pr.user_id = l.user_id
                        AND pr.restriction_type = 'xp_tracking'
                        AND pr.lifted_at IS NULL
                  )
                GROUP BY l.user_id, u.xp, u.level
                HAVING SUM(l.amount) > 0
                ORDER BY SUM(l.amount) DESC, l.user_id ASC
                LIMIT $4 OFFSET $5
                "#,
            )
            .bind(guild_id as i64)
            .bind(&cutoff)
            .bind(privacy_scope_key)
            .bind(clamped_limit)
            .bind(clamped_offset)
            .fetch_all(pool)
            .await?;
            Ok(rows)
        }
    }
}

pub async fn count_public_ranked_users_window(
    pool: &PgPool,
    guild_id: u64,
    privacy_scope_key: &str,
    window: XpLeaderboardWindow,
    now: DateTime<Utc>,
) -> XpResult<i64> {
    match window.cutoff_iso(now) {
        None => {
            let (count,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*)::bigint
                FROM users u
                WHERE u.guild_id = $1
                  AND u.xp > 0
                  AND NOT EXISTS (
                      SELECT 1 FROM processing_restrictions pr
                      WHERE pr.scope_key = $2
                        AND pr.user_id = u.user_id
                        AND pr.restriction_type = 'xp_tracking'
                        AND pr.lifted_at IS NULL
                  )
                "#,
            )
            .bind(guild_id as i64)
            .bind(privacy_scope_key)
            .fetch_one(pool)
            .await?;
            Ok(count)
        }
        Some(cutoff) => {
            let (count,): (i64,) = sqlx::query_as(
                r#"
                WITH guild_reset AS (
                    SELECT COALESCE(MAX(r.id), 0)::bigint AS max_id
                    FROM xp_ledger r
                    WHERE r.guild_id = $1 AND r.source = 'reset'
                ),
                user_resets AS (
                    SELECT ur.user_id, MAX(ur.id)::bigint AS max_id
                    FROM xp_ledger ur
                    WHERE ur.guild_id = $1 AND ur.source = 'user_reset'
                    GROUP BY ur.user_id
                )
                SELECT COUNT(*)::bigint
                FROM (
                    SELECT l.user_id
                    FROM xp_ledger l
                    CROSS JOIN guild_reset gr
                    LEFT JOIN user_resets ur
                      ON ur.user_id = l.user_id
                    WHERE l.guild_id = $1
                      AND l.source <> 'reset'
                      AND l.source <> 'user_reset'
                      AND l.created_at >= $2
                      AND l.id > GREATEST(gr.max_id, COALESCE(ur.max_id, 0))
                      AND NOT EXISTS (
                          SELECT 1 FROM processing_restrictions pr
                          WHERE pr.scope_key = $3
                            AND pr.user_id = l.user_id
                            AND pr.restriction_type = 'xp_tracking'
                            AND pr.lifted_at IS NULL
                      )
                    GROUP BY l.user_id
                    HAVING SUM(l.amount) > 0
                ) ranked
                "#,
            )
            .bind(guild_id as i64)
            .bind(&cutoff)
            .bind(privacy_scope_key)
            .fetch_one(pool)
            .await?;
            Ok(count)
        }
    }
}

pub async fn get_public_user_rank_window(
    pool: &PgPool,
    user_id: u64,
    guild_id: u64,
    privacy_scope_key: &str,
    window: XpLeaderboardWindow,
    now: DateTime<Utc>,
) -> XpResult<Option<(i64, i64)>> {
    // Opted-out users have no public rank.
    let (opted_out,): (bool,) = sqlx::query_as(
        "SELECT EXISTS(
            SELECT 1 FROM processing_restrictions
            WHERE scope_key = $1 AND user_id = $2
              AND restriction_type = 'xp_tracking' AND lifted_at IS NULL
        )",
    )
    .bind(privacy_scope_key)
    .bind(user_id as i64)
    .fetch_one(pool)
    .await?;
    if opted_out {
        return Ok(None);
    }

    match window.cutoff_iso(now) {
        None => {
            let row: Option<(i64,)> =
                sqlx::query_as("SELECT xp FROM users WHERE guild_id = $1 AND user_id = $2")
                    .bind(guild_id as i64)
                    .bind(user_id as i64)
                    .fetch_optional(pool)
                    .await?;
            let Some((xp,)) = row.filter(|(x,)| *x > 0) else {
                return Ok(None);
            };
            let (higher,): (i64,) = sqlx::query_as(
                r#"
                SELECT COUNT(*)::bigint
                FROM users u
                WHERE u.guild_id = $1
                  AND u.xp > 0
                  AND (u.xp > $2 OR (u.xp = $2 AND u.user_id < $3))
                  AND NOT EXISTS (
                      SELECT 1 FROM processing_restrictions pr
                      WHERE pr.scope_key = $4
                        AND pr.user_id = u.user_id
                        AND pr.restriction_type = 'xp_tracking'
                        AND pr.lifted_at IS NULL
                  )
                "#,
            )
            .bind(guild_id as i64)
            .bind(xp)
            .bind(user_id as i64)
            .bind(privacy_scope_key)
            .fetch_one(pool)
            .await?;
            Ok(Some((higher + 1, xp)))
        }
        Some(cutoff) => {
            let (my_period_xp,): (i64,) = sqlx::query_as(
                r#"
                SELECT COALESCE(SUM(amount), 0)::bigint
                FROM xp_ledger
                WHERE guild_id = $1
                  AND user_id = $2
                  AND source <> 'reset'
                  AND source <> 'user_reset'
                  AND created_at >= $3
                  AND id > COALESCE(
                      (
                          SELECT MAX(r.id)
                          FROM xp_ledger r
                          WHERE r.guild_id = $1
                            AND (r.source = 'reset' OR (r.source = 'user_reset' AND r.user_id = $2))
                      ),
                      0
                  )
                "#,
            )
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .bind(&cutoff)
            .fetch_one(pool)
            .await?;
            if my_period_xp <= 0 {
                return Ok(None);
            }
            let (higher,): (i64,) = sqlx::query_as(
                r#"
                WITH guild_reset AS (
                    SELECT COALESCE(MAX(r.id), 0)::bigint AS max_id
                    FROM xp_ledger r
                    WHERE r.guild_id = $1 AND r.source = 'reset'
                ),
                user_resets AS (
                    SELECT ur.user_id, MAX(ur.id)::bigint AS max_id
                    FROM xp_ledger ur
                    WHERE ur.guild_id = $1 AND ur.source = 'user_reset'
                    GROUP BY ur.user_id
                )
                SELECT COUNT(*)::bigint
                FROM (
                    SELECT l.user_id, SUM(l.amount)::bigint AS total
                    FROM xp_ledger l
                    CROSS JOIN guild_reset gr
                    LEFT JOIN user_resets ur
                      ON ur.user_id = l.user_id
                    WHERE l.guild_id = $1
                      AND l.source <> 'reset'
                      AND l.source <> 'user_reset'
                      AND l.created_at >= $2
                      AND l.id > GREATEST(gr.max_id, COALESCE(ur.max_id, 0))
                      AND NOT EXISTS (
                          SELECT 1 FROM processing_restrictions pr
                          WHERE pr.scope_key = $3
                            AND pr.user_id = l.user_id
                            AND pr.restriction_type = 'xp_tracking'
                            AND pr.lifted_at IS NULL
                      )
                    GROUP BY l.user_id
                    HAVING SUM(l.amount) > 0
                ) t
                WHERE t.total > $4 OR (t.total = $4 AND t.user_id < $5)
                "#,
            )
            .bind(guild_id as i64)
            .bind(&cutoff)
            .bind(privacy_scope_key)
            .bind(my_period_xp)
            .bind(user_id as i64)
            .fetch_one(pool)
            .await?;
            Ok(Some((higher + 1, my_period_xp)))
        }
    }
}

pub async fn get_member_daily_xp_usage(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    now: DateTime<Utc>,
) -> XpResult<MemberDailyXpUsage> {
    let settings = get_xp_settings(pool, guild_id).await?;
    let today_start = today_utc_start_iso(now);
    let rows: Vec<(String, i64)> = sqlx::query_as(
        r#"
        SELECT source, COALESCE(SUM(amount), 0)::bigint
        FROM xp_ledger
        WHERE guild_id = $1
          AND user_id = $2
          AND amount > 0
          AND created_at >= $3
        GROUP BY source
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(&today_start)
    .fetch_all(pool)
    .await?;

    let mut usage = MemberDailyXpUsage {
        utc_date: now.format("%Y-%m-%d").to_string(),
        message_used: 0,
        message_cap: settings.message_daily_cap,
        voice_used: 0,
        voice_cap: settings.voice_daily_cap,
        reaction_used: 0,
        reaction_cap: settings.reaction_daily_cap,
        admin_used: 0,
        admin_cap: settings.admin_daily_award_cap,
    };
    for (src, sum) in rows {
        match src.as_str() {
            "message" => usage.message_used = sum,
            "voice" => usage.voice_used = sum,
            "reaction" => usage.reaction_used = sum,
            "admin_award" => usage.admin_used = sum,
            _ => {}
        }
    }
    Ok(usage)
}

pub async fn list_xp_ledger(
    pool: &PgPool,
    guild_id: u64,
    user_id_filter: Option<u64>,
    source_filter: Option<XpSource>,
    limit: i64,
    offset: i64,
) -> XpResult<(Vec<XpLedgerRow>, i64)> {
    let clamped_limit = limit.clamp(1, 100);
    let clamped_offset = offset.clamp(0, 100_000);
    let uid_bind = user_id_filter.map(|u| u as i64);
    let src_bind = source_filter.map(XpSource::as_str);

    let mut count_qb =
        QueryBuilder::<Postgres>::new("SELECT COUNT(*) FROM xp_ledger WHERE guild_id = ");
    count_qb.push_bind(guild_id as i64);
    if let Some(uid) = uid_bind {
        count_qb.push(" AND user_id = ").push_bind(uid);
    }
    if let Some(src) = src_bind {
        count_qb.push(" AND source = ").push_bind(src);
    }
    let (total,): (i64,) = count_qb.build_query_as().fetch_one(pool).await?;

    if total == 0 {
        return Ok((Vec::new(), 0));
    }

    let mut rows_qb = QueryBuilder::<Postgres>::new(
        "SELECT id, guild_id, user_id, amount, source, reason, actor_id, idempotency_key, created_at \
         FROM xp_ledger WHERE guild_id = ",
    );
    rows_qb.push_bind(guild_id as i64);
    if let Some(uid) = uid_bind {
        rows_qb.push(" AND user_id = ").push_bind(uid);
    }
    if let Some(src) = src_bind {
        rows_qb.push(" AND source = ").push_bind(src);
    }
    rows_qb
        .push(" ORDER BY created_at DESC, id DESC LIMIT ")
        .push_bind(clamped_limit)
        .push(" OFFSET ")
        .push_bind(clamped_offset);

    let rows: Vec<XpLedgerRow> = rows_qb.build_query_as().fetch_all(pool).await?;

    Ok((rows, total))
}

fn random_reset_token() -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(48);
    for _ in 0..24 {
        let b: u8 = rng.random();
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Step 1 of guild-wide XP reset: inspect affected counts and issue a 10-minute single-use token.
pub async fn create_guild_reset_preview(
    pool: &PgPool,
    guild_id: u64,
    requested_by: u64,
    now: DateTime<Utc>,
) -> XpResult<GuildResetPreview> {
    let (affected_users, total_xp): (i64, i64) = sqlx::query_as(
        r#"
        SELECT COUNT(*)::bigint, COALESCE(SUM(xp), 0)::bigint
        FROM users
        WHERE guild_id = $1 AND xp > 0
        "#,
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    let token = random_reset_token();
    let expires_at = (now + Duration::minutes(GUILD_RESET_TOKEN_TTL_MINS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    sqlx::query(
        r#"
        INSERT INTO xp_guild_reset_tokens (
            token, guild_id, requested_by, affected_users, total_xp, expires_at
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
    )
    .bind(&token)
    .bind(guild_id as i64)
    .bind(requested_by as i64)
    .bind(affected_users)
    .bind(total_xp)
    .bind(&expires_at)
    .execute(pool)
    .await?;

    Ok(GuildResetPreview {
        confirmation_token: token,
        affected_users,
        total_xp,
        expires_at,
    })
}

/// Step 2 of guild-wide XP reset: atomically consume `confirmation_token`, append compensating
/// negative `admin_award` rows to `xp_ledger`, and reset every guild member to 0 XP / Level 1.
pub async fn execute_guild_reset(
    pool: &PgPool,
    guild_id: u64,
    requested_by: u64,
    confirmation_token: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> XpResult<GuildResetExecution> {
    let trimmed = confirmation_token.trim();
    if trimmed.is_empty() {
        return Err(XpError::Validation(
            "confirmation_token is required (request a reset preview first).".to_string(),
        ));
    }

    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut tx = pool.begin().await?;

    let consumed: Option<(String,)> = sqlx::query_as(
        r#"
        UPDATE xp_guild_reset_tokens
        SET used_at = $4
        WHERE token = $1
          AND guild_id = $2
          AND requested_by = $3
          AND used_at IS NULL
          AND expires_at >= $4
        RETURNING token
        "#,
    )
    .bind(trimmed)
    .bind(guild_id as i64)
    .bind(requested_by as i64)
    .bind(&now_iso)
    .fetch_optional(&mut *tx)
    .await?;

    if consumed.is_none() {
        tx.rollback().await?;
        return Err(XpError::Validation(
            "Invalid, expired, or already-used guild XP reset confirmation token. Preview again."
                .to_string(),
        ));
    }

    // Serialize the guild-wide reset against concurrent XP writes so no ledger row sequence ID
    // can interleave across the `source = 'reset'` watermark.
    lock_guild_xp_writes_exclusive_in_tx(&mut tx, guild_id).await?;

    let members: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, xp FROM users WHERE guild_id = $1 AND xp > 0 ORDER BY user_id ASC FOR UPDATE",
    )
    .bind(guild_id as i64)
    .fetch_all(&mut *tx)
    .await?;

    let ledger_reason =
        sanitize_ledger_reason(&format_admin_ledger_reason(if reason.trim().is_empty() {
            "Guild-wide XP reset"
        } else {
            reason
        }));

    let mut total_cleared = 0i64;
    let mut reset_user_ids: Vec<i64> = Vec::with_capacity(members.len());
    let mut reset_deltas: Vec<i64> = Vec::with_capacity(members.len());
    for &(uid, xp) in &members {
        total_cleared = total_cleared.saturating_add(xp);
        reset_user_ids.push(uid);
        reset_deltas.push(xp.saturating_neg());
    }

    if !reset_user_ids.is_empty() {
        sqlx::query(
            r#"
            INSERT INTO xp_ledger (
                guild_id, user_id, amount, source, reason, actor_id, idempotency_key, created_at
            )
            SELECT $1, u.user_id, u.amount, $2, $3, $4, NULL, $5
            FROM UNNEST($6::bigint[], $7::bigint[]) AS u(user_id, amount)
            "#,
        )
        .bind(guild_id as i64)
        .bind(XpSource::Reset.as_str())
        .bind(&ledger_reason)
        .bind(requested_by as i64)
        .bind(&now_iso)
        .bind(&reset_user_ids)
        .bind(&reset_deltas)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE users
            SET xp = 0,
                level = 1,
                updated_at = utc_now_iso()
            WHERE guild_id = $1 AND user_id = ANY($2)
            "#,
        )
        .bind(guild_id as i64)
        .bind(&reset_user_ids)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(GuildResetExecution {
        users_reset: members.len() as i64,
        total_xp_cleared: total_cleared,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_multiplier_picks_highest_matching_role() {
        let mults = vec![
            XpRoleMultiplierRow {
                guild_id: 1,
                role_id: 100,
                multiplier: 1.5,
                created_at: String::new(),
                updated_at: String::new(),
            },
            XpRoleMultiplierRow {
                guild_id: 1,
                role_id: 200,
                multiplier: 2.25,
                created_at: String::new(),
                updated_at: String::new(),
            },
        ];
        assert!((effective_multiplier_for_roles(&mults, &[999]) - 1.0).abs() < f64::EPSILON);
        assert!((effective_multiplier_for_roles(&mults, &[100]) - 1.5).abs() < f64::EPSILON);
        assert!((effective_multiplier_for_roles(&mults, &[100, 200]) - 2.25).abs() < f64::EPSILON);
        assert_eq!(apply_multiplier(20, 1.5), 30);
        assert_eq!(apply_multiplier(1, 0.2), 1);
        assert_eq!(apply_multiplier(0, 2.0), 0);
    }
}
