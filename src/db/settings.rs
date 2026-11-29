use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::serde_snowflake;

#[derive(Debug, Clone, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct GuildSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub welcome_graduation_threshold: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub welcome_wagon_report_channel_id: Option<i64>,
    pub pronoun_regex: Option<String>,
    pub pronoun_format_hint: Option<String>,
    pub gsheet_spreadsheet_id: Option<String>,
    pub gsheet_worksheet_name: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub mod_log_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub flag_alert_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub level_up_channel_id: Option<i64>,
    pub level_up_announcements: bool,
    pub sam_excluded_channel_ids: Option<String>,
    pub sam_excluded_category_ids: Option<String>,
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

    /// Resolve an optional string respecting explicit admin clearing before falling back to `.env`.
    pub fn resolve_opt_string<'a>(
        &'a self,
        db_val: Option<&'a str>,
        field_name: &str,
        env_val: Option<&'a str>,
    ) -> Option<String> {
        if let Some(s) = db_val.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
        if self.is_field_cleared(field_name) {
            return None;
        }
        env_val
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }
}

fn parse_id_json_list(raw: Option<&str>) -> HashSet<u64> {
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
    pub pronoun_regex: Option<String>,
    pub pronoun_format_hint: Option<String>,
    pub gsheet_spreadsheet_id: Option<String>,
    pub gsheet_worksheet_name: Option<String>,
    pub mod_log_channel_id: Option<u64>,
    pub flag_alert_channel_id: Option<u64>,
    pub level_up_channel_id: Option<u64>,
    pub level_up_announcements: bool,
    pub sam_excluded_channel_ids: Option<Vec<String>>,
    pub sam_excluded_category_ids: Option<Vec<String>>,
    pub cleared_fields: Vec<String>,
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
            pronoun_regex,
            pronoun_format_hint,
            gsheet_spreadsheet_id,
            gsheet_worksheet_name,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            CAST(level_up_announcements AS BOOLEAN) AS level_up_announcements,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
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
    let cleared_json = serde_json::to_string(&update.cleared_fields).ok();

    sqlx::query(
        r#"
        INSERT INTO guild_settings (
            guild_id,
            welcome_graduation_threshold,
            welcome_wagon_report_channel_id,
            pronoun_regex,
            pronoun_format_hint,
            gsheet_spreadsheet_id,
            gsheet_worksheet_name,
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            cleared_fields,
            updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        ON CONFLICT(guild_id) DO UPDATE SET
            welcome_graduation_threshold = excluded.welcome_graduation_threshold,
            welcome_wagon_report_channel_id = excluded.welcome_wagon_report_channel_id,
            pronoun_regex = excluded.pronoun_regex,
            pronoun_format_hint = excluded.pronoun_format_hint,
            gsheet_spreadsheet_id = excluded.gsheet_spreadsheet_id,
            gsheet_worksheet_name = excluded.gsheet_worksheet_name,
            mod_log_channel_id = excluded.mod_log_channel_id,
            flag_alert_channel_id = excluded.flag_alert_channel_id,
            level_up_channel_id = excluded.level_up_channel_id,
            level_up_announcements = excluded.level_up_announcements,
            sam_excluded_channel_ids = COALESCE(excluded.sam_excluded_channel_ids, guild_settings.sam_excluded_channel_ids),
            sam_excluded_category_ids = COALESCE(excluded.sam_excluded_category_ids, guild_settings.sam_excluded_category_ids),
            cleared_fields = excluded.cleared_fields,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        "#,
    )
    .bind(guild_id as i64)
    .bind(update.welcome_graduation_threshold)
    .bind(update.welcome_wagon_report_channel_id.map(|id| id as i64))
    .bind(&update.pronoun_regex)
    .bind(&update.pronoun_format_hint)
    .bind(&update.gsheet_spreadsheet_id)
    .bind(&update.gsheet_worksheet_name)
    .bind(update.mod_log_channel_id.map(|id| id as i64))
    .bind(update.flag_alert_channel_id.map(|id| id as i64))
    .bind(update.level_up_channel_id.map(|id| id as i64))
    .bind(update.level_up_announcements)
    .bind(&sam_excl_ch)
    .bind(&sam_excl_cat)
    .bind(&cleared_json)
    .execute(pool)
    .await?;

    get_guild_settings(pool, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}
