use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

#[derive(Debug, Clone, Default, Serialize, Deserialize, sqlx::FromRow)]
pub struct GuildSettingsRow {
    pub guild_id: i64,
    pub welcome_graduation_threshold: Option<i64>,
    pub welcome_wagon_report_channel_id: Option<i64>,
    pub pronoun_regex: Option<String>,
    pub gsheet_spreadsheet_id: Option<String>,
    pub gsheet_worksheet_name: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateGuildSettings {
    pub welcome_graduation_threshold: Option<i64>,
    pub welcome_wagon_report_channel_id: Option<u64>,
    pub pronoun_regex: Option<String>,
    pub gsheet_spreadsheet_id: Option<String>,
    pub gsheet_worksheet_name: Option<String>,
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
            gsheet_spreadsheet_id,
            gsheet_worksheet_name,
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
    sqlx::query(
        r#"
        INSERT INTO guild_settings (
            guild_id,
            welcome_graduation_threshold,
            welcome_wagon_report_channel_id,
            pronoun_regex,
            gsheet_spreadsheet_id,
            gsheet_worksheet_name,
            updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        ON CONFLICT(guild_id) DO UPDATE SET
            welcome_graduation_threshold = excluded.welcome_graduation_threshold,
            welcome_wagon_report_channel_id = excluded.welcome_wagon_report_channel_id,
            pronoun_regex = excluded.pronoun_regex,
            gsheet_spreadsheet_id = excluded.gsheet_spreadsheet_id,
            gsheet_worksheet_name = excluded.gsheet_worksheet_name,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        "#,
    )
    .bind(guild_id as i64)
    .bind(update.welcome_graduation_threshold)
    .bind(update.welcome_wagon_report_channel_id.map(|id| id as i64))
    .bind(&update.pronoun_regex)
    .bind(&update.gsheet_spreadsheet_id)
    .bind(&update.gsheet_worksheet_name)
    .execute(pool)
    .await?;

    get_guild_settings(pool, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}
