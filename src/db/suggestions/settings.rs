use sqlx::PgPool;

use super::{SuggestionError, SuggestionResult, SuggestionSettingsRow};

#[derive(Debug, Clone)]
pub struct SuggestionSettingsUpdate {
    pub enabled: bool,
    pub require_approval: bool,
    pub board_channel_id: Option<u64>,
    pub mod_alert_channel_id: Option<u64>,
    pub auto_create_discussion_thread: bool,
    pub allow_anonymous: bool,
    pub suggestions_per_day: i64,
}

impl SuggestionSettingsUpdate {
    pub fn validate(&self) -> SuggestionResult<()> {
        if !(1..=100).contains(&self.suggestions_per_day) {
            return Err(SuggestionError::Validation(
                "Suggestions per day limit must be between 1 and 100.".to_string(),
            ));
        }
        Ok(())
    }
}

pub async fn get_settings(pool: &PgPool, guild_id: u64) -> SuggestionResult<SuggestionSettingsRow> {
    let row: Option<SuggestionSettingsRow> = sqlx::query_as(
        r#"
        SELECT
            guild_id,
            enabled,
            require_approval,
            board_channel_id,
            mod_alert_channel_id,
            auto_create_discussion_thread,
            allow_anonymous,
            suggestions_per_day,
            updated_at
        FROM suggestion_settings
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
        return Ok(SuggestionSettingsRow::defaults_for_new_guild(guild_id));
    }
    Ok(SuggestionSettingsRow::defaults_for(guild_id))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    update: &SuggestionSettingsUpdate,
) -> SuggestionResult<SuggestionSettingsRow> {
    update.validate()?;

    sqlx::query(
        r#"
        INSERT INTO suggestion_settings (
            guild_id,
            enabled,
            require_approval,
            board_channel_id,
            mod_alert_channel_id,
            auto_create_discussion_thread,
            allow_anonymous,
            suggestions_per_day,
            updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            require_approval = EXCLUDED.require_approval,
            board_channel_id = EXCLUDED.board_channel_id,
            mod_alert_channel_id = EXCLUDED.mod_alert_channel_id,
            auto_create_discussion_thread = EXCLUDED.auto_create_discussion_thread,
            allow_anonymous = EXCLUDED.allow_anonymous,
            suggestions_per_day = EXCLUDED.suggestions_per_day,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .bind(update.enabled)
    .bind(update.require_approval)
    .bind(update.board_channel_id.map(|v| v as i64))
    .bind(update.mod_alert_channel_id.map(|v| v as i64))
    .bind(update.auto_create_discussion_thread)
    .bind(update.allow_anonymous)
    .bind(update.suggestions_per_day)
    .execute(pool)
    .await?;

    get_settings(pool, guild_id).await
}
