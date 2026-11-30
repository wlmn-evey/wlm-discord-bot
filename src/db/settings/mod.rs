mod mutations;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::serde_snowflake;

pub use mutations::{
    SamExclusionMutation, SamExclusionTarget, mutate_sam_exclusion, mutate_xp_exclusion,
    set_tomato_splatted_role_id, update_level_up_settings, update_sam_digest_settings,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct GuildSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub welcome_graduation_threshold: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub welcome_wagon_report_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub welcome_celebration_channel_id: Option<i64>,
    pub pronoun_regex: Option<String>,
    pub pronoun_format_hint: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_log_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub flag_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub level_up_channel_id: Option<i64>,
    pub level_up_announcements: bool,
    pub level_up_overflow_only: bool,
    pub sam_excluded_channel_ids: Option<String>,
    pub sam_excluded_category_ids: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub sam_report_channel_id: Option<i64>,
    pub sam_digest_cadence: String,
    pub xp_excluded_channel_ids: Option<String>,
    pub xp_excluded_category_ids: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub tomato_splatted_role_id: Option<i64>,
    pub busy_mode: String,
    pub busy_exempt_channel_ids: Option<String>,
    pub busy_exempt_category_ids: Option<String>,
    pub cleared_fields: Option<String>,
    pub updated_at: Option<String>,
}

impl GuildSettingsRow {
    /// Parse the JSON array of field names explicitly cleared by an admin (so `.env` fallback doesn't snap back).
    pub fn cleared_field_set(&self) -> HashSet<String> {
        self.cleared_fields
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    pub fn is_field_cleared(&self, field: &str) -> bool {
        self.cleared_field_set().contains(field)
    }

    pub fn excluded_sam_channels(&self) -> HashSet<u64> {
        parse_id_json_list(self.sam_excluded_channel_ids.as_deref())
    }

    pub fn excluded_sam_categories(&self) -> HashSet<u64> {
        parse_id_json_list(self.sam_excluded_category_ids.as_deref())
    }

    pub fn excluded_xp_channels(&self) -> HashSet<u64> {
        parse_id_json_list(self.xp_excluded_channel_ids.as_deref())
    }

    pub fn excluded_xp_categories(&self) -> HashSet<u64> {
        parse_id_json_list(self.xp_excluded_category_ids.as_deref())
    }

    pub fn busy_exempt_channels(&self) -> HashSet<u64> {
        parse_id_json_list(self.busy_exempt_channel_ids.as_deref())
    }

    pub fn busy_exempt_categories(&self) -> HashSet<u64> {
        parse_id_json_list(self.busy_exempt_category_ids.as_deref())
    }

    pub fn sam_digest_cadence_str(&self) -> &'static str {
        normalize_sam_digest_cadence(Some(self.sam_digest_cadence.as_str()))
    }

    pub fn busy_mode_str(&self) -> &'static str {
        normalize_busy_mode(Some(self.busy_mode.as_str()))
    }

    /// Resolve an optional channel ID respecting explicit admin clearing before falling back to `.env`.
    pub fn resolve_opt_u64(
        &self,
        db_val: Option<i64>,
        field_name: &str,
        env_val: Option<u64>,
    ) -> Option<u64> {
        if let Some(id) = db_val.and_then(serde_snowflake::from_db_id) {
            return Some(id.get());
        }
        if self.is_field_cleared(field_name) {
            return None;
        }
        env_val
    }
}

pub(super) fn parse_id_json_list(raw: Option<&str>) -> HashSet<u64> {
    raw.and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| {
            serde_snowflake::parse_snowflake(&id)
                .ok()
                .map(|nz| nz.get())
        })
        .collect()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateGuildSettings {
    pub welcome_graduation_threshold: Option<i64>,
    pub welcome_wagon_report_channel_id: Option<u64>,
    pub welcome_celebration_channel_id: Option<u64>,
    pub pronoun_regex: Option<String>,
    pub pronoun_format_hint: Option<String>,
    pub mod_log_channel_id: Option<u64>,
    pub flag_alert_channel_id: Option<u64>,
    pub level_up_channel_id: Option<u64>,
    pub level_up_announcements: bool,
    pub level_up_overflow_only: Option<bool>,
    pub sam_excluded_channel_ids: Option<Vec<String>>,
    pub sam_excluded_category_ids: Option<Vec<String>>,
    pub sam_report_channel_id: Option<u64>,
    pub sam_digest_cadence: Option<String>,
    pub xp_excluded_channel_ids: Option<Vec<String>>,
    pub xp_excluded_category_ids: Option<Vec<String>>,
    pub tomato_splatted_role_id: Option<u64>,
    pub busy_mode: Option<String>,
    pub busy_exempt_channel_ids: Option<Vec<String>>,
    pub busy_exempt_category_ids: Option<Vec<String>>,
    pub cleared_fields: Vec<String>,
}

pub fn normalize_sam_digest_cadence(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("off") {
        "daily" => "daily",
        "weekly" => "weekly",
        "alerts_only" => "alerts_only",
        _ => "off",
    }
}

pub fn normalize_busy_mode(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("balanced") {
        "off" => "off",
        "gentle" => "gentle",
        "strict" => "strict",
        _ => "balanced",
    }
}

pub async fn get_guild_settings(
    pool: &SqlitePool,
    guild_id: u64,
) -> sqlx::Result<Option<GuildSettingsRow>> {
    sqlx::query_as(
        r#"
        SELECT
            guild_id,
            welcome_graduation_threshold,
            welcome_wagon_report_channel_id,
            welcome_celebration_channel_id,
            pronoun_regex,
            pronoun_format_hint,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            CAST(level_up_announcements AS BOOLEAN) AS level_up_announcements,
            CAST(COALESCE(level_up_overflow_only, 0) AS BOOLEAN) AS level_up_overflow_only,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            COALESCE(sam_digest_cadence, 'off') AS sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
            COALESCE(busy_mode, 'balanced') AS busy_mode,
            busy_exempt_channel_ids,
            busy_exempt_category_ids,
            cleared_fields,
            updated_at
        FROM guild_settings
        WHERE guild_id = ?
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

pub async fn upsert_guild_settings(
    pool: &SqlitePool,
    guild_id: u64,
    update: &UpdateGuildSettings,
) -> sqlx::Result<GuildSettingsRow> {
    let sam_excl_ch = update
        .sam_excluded_channel_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let sam_excl_cat = update
        .sam_excluded_category_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let xp_excl_ch = update
        .xp_excluded_channel_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let xp_excl_cat = update
        .xp_excluded_category_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let busy_ex_ch = update
        .busy_exempt_channel_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let busy_ex_cat = update
        .busy_exempt_category_ids
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let sam_cadence = update
        .sam_digest_cadence
        .as_deref()
        .map(|s| normalize_sam_digest_cadence(Some(s)));
    let busy_mode = update
        .busy_mode
        .as_deref()
        .map(|s| normalize_busy_mode(Some(s)));
    let overflow_only = update
        .level_up_overflow_only
        .map(|b| if b { 1i64 } else { 0i64 });
    let cleared_json = serde_json::to_string(&update.cleared_fields).ok();

    sqlx::query(
        r#"
        INSERT INTO guild_settings (
            guild_id,
            welcome_graduation_threshold,
            welcome_wagon_report_channel_id,
            welcome_celebration_channel_id,
            pronoun_regex,
            pronoun_format_hint,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements,
            level_up_overflow_only,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
            busy_mode,
            busy_exempt_channel_ids,
            busy_exempt_category_ids,
            cleared_fields,
            updated_at
        )
        VALUES (
            ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
            COALESCE(?, 0),
            ?, ?, ?, COALESCE(?, 'off'), ?, ?, ?,
            COALESCE(?, 'balanced'),
            COALESCE(?, '[]'),
            COALESCE(?, '[]'),
            ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        )
        ON CONFLICT(guild_id) DO UPDATE SET
            welcome_graduation_threshold = excluded.welcome_graduation_threshold,
            welcome_wagon_report_channel_id = excluded.welcome_wagon_report_channel_id,
            welcome_celebration_channel_id = excluded.welcome_celebration_channel_id,
            pronoun_regex = excluded.pronoun_regex,
            pronoun_format_hint = excluded.pronoun_format_hint,
            mod_log_channel_id = excluded.mod_log_channel_id,
            flag_alert_channel_id = excluded.flag_alert_channel_id,
            level_up_channel_id = excluded.level_up_channel_id,
            level_up_announcements = excluded.level_up_announcements,
            level_up_overflow_only = COALESCE(?, guild_settings.level_up_overflow_only),
            sam_excluded_channel_ids = COALESCE(excluded.sam_excluded_channel_ids, guild_settings.sam_excluded_channel_ids),
            sam_excluded_category_ids = COALESCE(excluded.sam_excluded_category_ids, guild_settings.sam_excluded_category_ids),
            sam_report_channel_id = excluded.sam_report_channel_id,
            sam_digest_cadence = COALESCE(?, guild_settings.sam_digest_cadence),
            xp_excluded_channel_ids = COALESCE(excluded.xp_excluded_channel_ids, guild_settings.xp_excluded_channel_ids),
            xp_excluded_category_ids = COALESCE(excluded.xp_excluded_category_ids, guild_settings.xp_excluded_category_ids),
            tomato_splatted_role_id = excluded.tomato_splatted_role_id,
            busy_mode = COALESCE(?, guild_settings.busy_mode),
            busy_exempt_channel_ids = COALESCE(?, guild_settings.busy_exempt_channel_ids),
            busy_exempt_category_ids = COALESCE(?, guild_settings.busy_exempt_category_ids),
            cleared_fields = excluded.cleared_fields,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        "#,
    )
    .bind(guild_id as i64)
    .bind(update.welcome_graduation_threshold)
    .bind(update.welcome_wagon_report_channel_id.map(|id| id as i64))
    .bind(update.welcome_celebration_channel_id.map(|id| id as i64))
    .bind(&update.pronoun_regex)
    .bind(&update.pronoun_format_hint)
    .bind(update.mod_log_channel_id.map(|id| id as i64))
    .bind(update.flag_alert_channel_id.map(|id| id as i64))
    .bind(update.level_up_channel_id.map(|id| id as i64))
    .bind(update.level_up_announcements)
    .bind(overflow_only)
    .bind(&sam_excl_ch)
    .bind(&sam_excl_cat)
    .bind(update.sam_report_channel_id.map(|id| id as i64))
    .bind(sam_cadence)
    .bind(&xp_excl_ch)
    .bind(&xp_excl_cat)
    .bind(update.tomato_splatted_role_id.map(|id| id as i64))
    .bind(busy_mode)
    .bind(&busy_ex_ch)
    .bind(&busy_ex_cat)
    .bind(&cleared_json)
    .bind(overflow_only)
    .bind(sam_cadence)
    .bind(busy_mode)
    .bind(&busy_ex_ch)
    .bind(&busy_ex_cat)
    .execute(pool)
    .await?;

    get_guild_settings(pool, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}
