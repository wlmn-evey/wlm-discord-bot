use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::serde_snowflake;

use super::{
    DEFAULT_ACTION_INTERVAL_MAX_MINUTES, DEFAULT_ACTION_INTERVAL_MIN_MINUTES,
    DEFAULT_AMMO_EXPIRY_HOURS, DEFAULT_BASE_DURATION_MINUTES, DEFAULT_FEED_COOLDOWN_SECONDS,
    DEFAULT_MAX_DURATION_MINUTES, DEFAULT_SPAWN_CHANCE, GooseError, GooseResult,
};

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct GooseSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
    pub spawn_chance: f64,
    pub base_duration_minutes: i64,
    pub max_duration_minutes: i64,
    pub feed_cooldown_seconds: i64,
    pub action_interval_min_minutes: i64,
    pub action_interval_max_minutes: i64,
    pub ammo_expiry_hours: i64,
    pub footprints_enabled: bool,
    pub new_member_bonus_enabled: bool,
    pub updated_at: String,
}

impl GooseSettingsRow {
    pub fn default_for_guild(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            enabled: false,
            channel_id: None,
            spawn_chance: DEFAULT_SPAWN_CHANCE,
            base_duration_minutes: DEFAULT_BASE_DURATION_MINUTES,
            max_duration_minutes: DEFAULT_MAX_DURATION_MINUTES,
            feed_cooldown_seconds: DEFAULT_FEED_COOLDOWN_SECONDS,
            action_interval_min_minutes: DEFAULT_ACTION_INTERVAL_MIN_MINUTES,
            action_interval_max_minutes: DEFAULT_ACTION_INTERVAL_MAX_MINUTES,
            ammo_expiry_hours: DEFAULT_AMMO_EXPIRY_HOURS,
            footprints_enabled: true,
            new_member_bonus_enabled: true,
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateGooseSettings {
    pub enabled: Option<bool>,
    pub channel_id: Option<Option<u64>>,
    pub spawn_chance: Option<f64>,
    pub base_duration_minutes: Option<i64>,
    pub max_duration_minutes: Option<i64>,
    pub feed_cooldown_seconds: Option<i64>,
    pub action_interval_min_minutes: Option<i64>,
    pub action_interval_max_minutes: Option<i64>,
    pub ammo_expiry_hours: Option<i64>,
    pub footprints_enabled: Option<bool>,
    pub new_member_bonus_enabled: Option<bool>,
}

pub async fn get_settings(pool: &PgPool, guild_id: u64) -> GooseResult<GooseSettingsRow> {
    let row: Option<GooseSettingsRow> = sqlx::query_as(
        r#"
        SELECT
            guild_id, enabled, channel_id, spawn_chance,
            base_duration_minutes, max_duration_minutes,
            feed_cooldown_seconds, action_interval_min_minutes,
            action_interval_max_minutes, ammo_expiry_hours,
            footprints_enabled, new_member_bonus_enabled, updated_at
        FROM goose_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row.unwrap_or_else(|| GooseSettingsRow::default_for_guild(guild_id)))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    patch: &UpdateGooseSettings,
) -> GooseResult<GooseSettingsRow> {
    let mut tx = pool.begin().await?;
    let defaults = GooseSettingsRow::default_for_guild(guild_id);

    sqlx::query(
        r#"
        INSERT INTO goose_settings (
            guild_id, enabled, channel_id, spawn_chance,
            base_duration_minutes, max_duration_minutes,
            feed_cooldown_seconds, action_interval_min_minutes,
            action_interval_max_minutes, ammo_expiry_hours,
            footprints_enabled, new_member_bonus_enabled, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .bind(defaults.enabled)
    .bind(defaults.channel_id)
    .bind(defaults.spawn_chance)
    .bind(defaults.base_duration_minutes)
    .bind(defaults.max_duration_minutes)
    .bind(defaults.feed_cooldown_seconds)
    .bind(defaults.action_interval_min_minutes)
    .bind(defaults.action_interval_max_minutes)
    .bind(defaults.ammo_expiry_hours)
    .bind(defaults.footprints_enabled)
    .bind(defaults.new_member_bonus_enabled)
    .execute(&mut *tx)
    .await?;

    let current: GooseSettingsRow = sqlx::query_as(
        r#"
        SELECT
            guild_id, enabled, channel_id, spawn_chance,
            base_duration_minutes, max_duration_minutes,
            feed_cooldown_seconds, action_interval_min_minutes,
            action_interval_max_minutes, ammo_expiry_hours,
            footprints_enabled, new_member_bonus_enabled, updated_at
        FROM goose_settings
        WHERE guild_id = $1
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let enabled = patch.enabled.unwrap_or(current.enabled);
    let channel_id = match patch.channel_id {
        Some(Some(id)) => Some(id as i64),
        Some(None) => None,
        None => current.channel_id,
    };
    let spawn_chance = patch.spawn_chance.unwrap_or(current.spawn_chance);
    if !spawn_chance.is_finite() || !(0.0..=1.0).contains(&spawn_chance) {
        return Err(GooseError::Validation(
            "spawn_chance must be between 0.0 (0%) and 1.0 (100%).".to_string(),
        ));
    }

    let base_duration_minutes = patch
        .base_duration_minutes
        .unwrap_or(current.base_duration_minutes);
    if !(15..=360).contains(&base_duration_minutes) {
        return Err(GooseError::Validation(
            "base_duration_minutes must be between 15 and 360.".to_string(),
        ));
    }

    let max_duration_minutes = patch
        .max_duration_minutes
        .unwrap_or(current.max_duration_minutes);
    if max_duration_minutes < base_duration_minutes || max_duration_minutes > 720 {
        return Err(GooseError::Validation(format!(
            "max_duration_minutes must be between {base_duration_minutes} (base duration) and 720."
        )));
    }

    let feed_cooldown_seconds = patch
        .feed_cooldown_seconds
        .unwrap_or(current.feed_cooldown_seconds);
    if !(30..=3600).contains(&feed_cooldown_seconds) {
        return Err(GooseError::Validation(
            "feed_cooldown_seconds must be between 30 and 3600.".to_string(),
        ));
    }

    let action_interval_min_minutes = patch
        .action_interval_min_minutes
        .unwrap_or(current.action_interval_min_minutes);
    if !(1..=60).contains(&action_interval_min_minutes) {
        return Err(GooseError::Validation(
            "action_interval_min_minutes must be between 1 and 60.".to_string(),
        ));
    }

    let action_interval_max_minutes = patch
        .action_interval_max_minutes
        .unwrap_or(current.action_interval_max_minutes);
    if action_interval_max_minutes < action_interval_min_minutes
        || action_interval_max_minutes > 120
    {
        return Err(GooseError::Validation(format!(
            "action_interval_max_minutes must be between {action_interval_min_minutes} and 120."
        )));
    }

    let ammo_expiry_hours = patch.ammo_expiry_hours.unwrap_or(current.ammo_expiry_hours);
    if !(1..=720).contains(&ammo_expiry_hours) {
        return Err(GooseError::Validation(
            "ammo_expiry_hours must be between 1 and 720.".to_string(),
        ));
    }

    let footprints_enabled = patch
        .footprints_enabled
        .unwrap_or(current.footprints_enabled);
    let new_member_bonus_enabled = patch
        .new_member_bonus_enabled
        .unwrap_or(current.new_member_bonus_enabled);

    let saved: GooseSettingsRow = sqlx::query_as(
        r#"
        UPDATE goose_settings
        SET enabled = $2,
            channel_id = $3,
            spawn_chance = $4,
            base_duration_minutes = $5,
            max_duration_minutes = $6,
            feed_cooldown_seconds = $7,
            action_interval_min_minutes = $8,
            action_interval_max_minutes = $9,
            ammo_expiry_hours = $10,
            footprints_enabled = $11,
            new_member_bonus_enabled = $12,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
        RETURNING
            guild_id, enabled, channel_id, spawn_chance,
            base_duration_minutes, max_duration_minutes,
            feed_cooldown_seconds, action_interval_min_minutes,
            action_interval_max_minutes, ammo_expiry_hours,
            footprints_enabled, new_member_bonus_enabled, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(enabled)
    .bind(channel_id)
    .bind(spawn_chance)
    .bind(base_duration_minutes)
    .bind(max_duration_minutes)
    .bind(feed_cooldown_seconds)
    .bind(action_interval_min_minutes)
    .bind(action_interval_max_minutes)
    .bind(ammo_expiry_hours)
    .bind(footprints_enabled)
    .bind(new_member_bonus_enabled)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(saved)
}
