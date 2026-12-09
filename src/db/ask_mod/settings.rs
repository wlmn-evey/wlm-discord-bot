use sqlx::PgPool;

use crate::serde_snowflake::{parse_snowflake, truncate_chars};

use super::{
    AskModError, AskModResult, AskModSettingsRow, DEFAULT_SLA_MINUTES, SLA_MINUTES_MAX,
    SLA_MINUTES_MIN, VALID_AUTO_ARCHIVE_MINUTES, WELCOME_MSG_MAX_LEN,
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

#[derive(Debug, Clone)]
pub struct AskModSlaSettingsUpdate {
    pub sla_reminder_enabled: bool,
    pub sla_minutes: i32,
    pub sla_alert_channel_id: Option<u64>,
    pub sla_alert_role_id: Option<u64>,
}

impl Default for AskModSlaSettingsUpdate {
    fn default() -> Self {
        Self {
            sla_reminder_enabled: false,
            sla_minutes: DEFAULT_SLA_MINUTES,
            sla_alert_channel_id: None,
            sla_alert_role_id: None,
        }
    }
}

impl AskModSlaSettingsUpdate {
    pub fn validate(&self) -> AskModResult<()> {
        if !(SLA_MINUTES_MIN..=SLA_MINUTES_MAX).contains(&self.sla_minutes) {
            return Err(AskModError::Validation(format!(
                "SLA reminder threshold must be between {SLA_MINUTES_MIN} and {SLA_MINUTES_MAX} minutes."
            )));
        }
        Ok(())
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
            sla_reminder_enabled,
            sla_minutes,
            sla_alert_channel_id,
            sla_alert_role_id,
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

/// Atomically upsert both base Ask a Mod settings and SLA breach reminder settings in one query.
pub async fn upsert_settings_with_sla(
    pool: &PgPool,
    guild_id: u64,
    update: &AskModSettingsUpdate,
    sla: &AskModSlaSettingsUpdate,
) -> AskModResult<AskModSettingsRow> {
    let clean_roles = update.validate()?;
    sla.validate()?;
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
            sla_reminder_enabled,
            sla_minutes,
            sla_alert_channel_id,
            sla_alert_role_id,
            updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, utc_now_iso())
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
            sla_reminder_enabled = EXCLUDED.sla_reminder_enabled,
            sla_minutes = EXCLUDED.sla_minutes,
            sla_alert_channel_id = EXCLUDED.sla_alert_channel_id,
            sla_alert_role_id = EXCLUDED.sla_alert_role_id,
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
    .bind(sla.sla_reminder_enabled)
    .bind(sla.sla_minutes)
    .bind(sla.sla_alert_channel_id.map(|v| v as i64))
    .bind(sla.sla_alert_role_id.map(|v| v as i64))
    .execute(pool)
    .await?;

    get_settings(pool, guild_id).await
}

/// Update only the SLA breach reminder settings for `guild_id`, preserving base Ask a Mod settings
/// (or initializing them with guild-appropriate defaults if no row exists yet).
pub async fn update_sla_settings(
    pool: &PgPool,
    guild_id: u64,
    sla: &AskModSlaSettingsUpdate,
) -> AskModResult<AskModSettingsRow> {
    sla.validate()?;
    let res = sqlx::query(
        r#"
        UPDATE ask_mod_settings
        SET sla_reminder_enabled = $1,
            sla_minutes = $2,
            sla_alert_channel_id = $3,
            sla_alert_role_id = $4,
            updated_at = utc_now_iso()
        WHERE guild_id = $5
        "#,
    )
    .bind(sla.sla_reminder_enabled)
    .bind(sla.sla_minutes)
    .bind(sla.sla_alert_channel_id.map(|v| v as i64))
    .bind(sla.sla_alert_role_id.map(|v| v as i64))
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    if res.rows_affected() == 0 {
        let cur = get_settings(pool, guild_id).await?;
        let base = AskModSettingsUpdate {
            enabled: cur.enabled,
            parent_channel_id: cur
                .parent_channel_id
                .and_then(crate::serde_snowflake::from_db_id)
                .map(|n| n.get()),
            staff_alert_channel_id: cur
                .staff_alert_channel_id
                .and_then(crate::serde_snowflake::from_db_id)
                .map(|n| n.get()),
            ping_role_ids: cur
                .parsed_ping_role_ids()
                .into_iter()
                .map(|id| id.to_string())
                .collect(),
            max_open_per_user: cur.max_open_per_user,
            cooldown_minutes: cur.cooldown_minutes,
            auto_archive_minutes: cur.auto_archive_minutes,
            welcome_message: cur.welcome_message,
            dm_on_close: cur.dm_on_close,
        };
        return upsert_settings_with_sla(pool, guild_id, &base, sla).await;
    }

    get_settings(pool, guild_id).await
}
