use sqlx::PgPool;

use crate::serde_snowflake::{parse_snowflake, truncate_chars};

use super::{
    AskModError, AskModResult, AskModSettingsRow, VALID_AUTO_ARCHIVE_MINUTES, WELCOME_MSG_MAX_LEN,
};

#[derive(Debug, Clone)]
pub struct AskModSettingsUpdate {
    pub enabled: bool,
    pub parent_channel_id: Option<u64>,
    pub staff_alert_channel_id: Option<u64>,
    pub ping_role_ids: Vec<String>,
    pub max_open_per_user: i64,
    pub cooldown_minutes: i64,
    pub auto_archive_minutes: i64,
    pub welcome_message: Option<String>,
    pub dm_on_close: bool,
}

impl AskModSettingsUpdate {
    pub fn validate(&self) -> AskModResult<Vec<String>> {
        if !(1..=10).contains(&self.max_open_per_user) {
            return Err(AskModError::Validation(
                "Max open inquiries per member must be between 1 and 10.".to_string(),
            ));
        }
        if !(0..=1440).contains(&self.cooldown_minutes) {
            return Err(AskModError::Validation(
                "Cooldown must be between 0 and 1440 minutes.".to_string(),
            ));
        }
        if !VALID_AUTO_ARCHIVE_MINUTES.contains(&self.auto_archive_minutes) {
            return Err(AskModError::Validation(
                "Auto-archive duration must be 60 (1h), 1440 (1d), 4320 (3d), or 10080 (7d) minutes."
                    .to_string(),
            ));
        }
        let mut clean_roles = Vec::with_capacity(self.ping_role_ids.len().min(20));
        for raw in self.ping_role_ids.iter().take(20) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let nz = parse_snowflake(trimmed).map_err(|msg| {
                AskModError::Validation(format!("Invalid ping_role_ids entry: {msg}"))
            })?;
            let id_str = nz.get().to_string();
            if !clean_roles.contains(&id_str) {
                clean_roles.push(id_str);
            }
        }
        Ok(clean_roles)
    }
}

pub async fn get_settings(pool: &PgPool, guild_id: u64) -> AskModResult<AskModSettingsRow> {
    let row: Option<AskModSettingsRow> = sqlx::query_as(
        r#"
        SELECT
            guild_id,
            enabled,
            parent_channel_id,
            staff_alert_channel_id,
            ping_role_ids,
            max_open_per_user,
            cooldown_minutes,
            auto_archive_minutes,
            welcome_message,
            dm_on_close,
            updated_at
        FROM ask_mod_settings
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
        return Ok(AskModSettingsRow::defaults_for_new_guild(guild_id));
    }
    Ok(AskModSettingsRow::defaults_for(guild_id))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    update: &AskModSettingsUpdate,
) -> AskModResult<AskModSettingsRow> {
    let clean_roles = update.validate()?;
    let roles_json = serde_json::to_string(&clean_roles).unwrap_or_else(|_| "[]".to_string());
    let clean_welcome = update
        .welcome_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, WELCOME_MSG_MAX_LEN));

    sqlx::query(
        r#"
        INSERT INTO ask_mod_settings (
            guild_id,
            enabled,
            parent_channel_id,
            staff_alert_channel_id,
            ping_role_ids,
            max_open_per_user,
            cooldown_minutes,
            auto_archive_minutes,
            welcome_message,
            dm_on_close,
            updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            enabled = EXCLUDED.enabled,
            parent_channel_id = EXCLUDED.parent_channel_id,
            staff_alert_channel_id = EXCLUDED.staff_alert_channel_id,
            ping_role_ids = EXCLUDED.ping_role_ids,
            max_open_per_user = EXCLUDED.max_open_per_user,
            cooldown_minutes = EXCLUDED.cooldown_minutes,
            auto_archive_minutes = EXCLUDED.auto_archive_minutes,
            welcome_message = EXCLUDED.welcome_message,
            dm_on_close = EXCLUDED.dm_on_close,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .bind(update.enabled)
    .bind(update.parent_channel_id.map(|v| v as i64))
    .bind(update.staff_alert_channel_id.map(|v| v as i64))
    .bind(&roles_json)
    .bind(update.max_open_per_user)
    .bind(update.cooldown_minutes)
    .bind(update.auto_archive_minutes)
    .bind(clean_welcome.as_deref())
    .bind(update.dm_on_close)
    .execute(pool)
    .await?;

    get_settings(pool, guild_id).await
}
