use std::collections::{BTreeSet, HashSet};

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
    pub sam_excluded_channel_ids: Option<String>,
    pub sam_excluded_category_ids: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub sam_report_channel_id: Option<i64>,
    pub sam_digest_cadence: String,
    pub xp_excluded_channel_ids: Option<String>,
    pub xp_excluded_category_ids: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub tomato_splatted_role_id: Option<i64>,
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

    pub fn sam_digest_cadence_str(&self) -> &'static str {
        normalize_sam_digest_cadence(Some(self.sam_digest_cadence.as_str()))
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
    pub welcome_celebration_channel_id: Option<u64>,
    pub pronoun_regex: Option<String>,
    pub pronoun_format_hint: Option<String>,
    pub mod_log_channel_id: Option<u64>,
    pub flag_alert_channel_id: Option<u64>,
    pub level_up_channel_id: Option<u64>,
    pub level_up_announcements: bool,
    pub sam_excluded_channel_ids: Option<Vec<String>>,
    pub sam_excluded_category_ids: Option<Vec<String>>,
    pub sam_report_channel_id: Option<u64>,
    pub sam_digest_cadence: Option<String>,
    pub xp_excluded_channel_ids: Option<Vec<String>>,
    pub xp_excluded_category_ids: Option<Vec<String>>,
    pub tomato_splatted_role_id: Option<u64>,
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
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            COALESCE(sam_digest_cadence, 'off') AS sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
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
    let sam_cadence = update
        .sam_digest_cadence
        .as_deref()
        .map(|s| normalize_sam_digest_cadence(Some(s)));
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
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            sam_report_channel_id,
            sam_digest_cadence,
            xp_excluded_channel_ids,
            xp_excluded_category_ids,
            tomato_splatted_role_id,
            cleared_fields,
            updated_at
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, 'off'), ?, ?, ?, ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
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
            sam_excluded_channel_ids = COALESCE(excluded.sam_excluded_channel_ids, guild_settings.sam_excluded_channel_ids),
            sam_excluded_category_ids = COALESCE(excluded.sam_excluded_category_ids, guild_settings.sam_excluded_category_ids),
            sam_report_channel_id = excluded.sam_report_channel_id,
            sam_digest_cadence = COALESCE(?, guild_settings.sam_digest_cadence),
            xp_excluded_channel_ids = COALESCE(excluded.xp_excluded_channel_ids, guild_settings.xp_excluded_channel_ids),
            xp_excluded_category_ids = COALESCE(excluded.xp_excluded_category_ids, guild_settings.xp_excluded_category_ids),
            tomato_splatted_role_id = excluded.tomato_splatted_role_id,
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
    .bind(&sam_excl_ch)
    .bind(&sam_excl_cat)
    .bind(update.sam_report_channel_id.map(|id| id as i64))
    .bind(sam_cadence)
    .bind(&xp_excl_ch)
    .bind(&xp_excl_cat)
    .bind(update.tomato_splatted_role_id.map(|id| id as i64))
    .bind(&cleared_json)
    .bind(sam_cadence)
    .execute(pool)
    .await?;

    get_guild_settings(pool, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

/// Persist the auto-created or admin-selected `🍅 Splatted` role ID without disturbing other fields.
pub async fn set_tomato_splatted_role_id(
    pool: &SqlitePool,
    guild_id: u64,
    role_id: Option<u64>,
    mark_cleared: bool,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO guild_settings (guild_id, level_up_announcements, updated_at)
        VALUES (?, 1, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_cleared,): (Option<String>,) =
        sqlx::query_as("SELECT cleared_fields FROM guild_settings WHERE guild_id = ?")
            .bind(guild_id as i64)
            .fetch_one(&mut *tx)
            .await?;
    let mut cleared: BTreeSet<String> = raw_cleared
        .as_deref()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    if role_id.is_some() {
        cleared.remove("tomato_splatted_role_id");
    } else if mark_cleared {
        cleared.insert("tomato_splatted_role_id".to_string());
    }
    let cleared_vec: Vec<String> = cleared.into_iter().collect();
    let cleared_json = serde_json::to_string(&cleared_vec).ok();

    sqlx::query(
        r#"
        UPDATE guild_settings
        SET tomato_splatted_role_id = ?,
            cleared_fields = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE guild_id = ?
        "#,
    )
    .bind(role_id.map(|id| id as i64))
    .bind(&cleared_json)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Atomically update only the level-up announcement toggle and channel (preserving other settings).
pub async fn update_level_up_settings(
    pool: &SqlitePool,
    guild_id: u64,
    announcements: bool,
    channel_id: Option<u64>,
) -> sqlx::Result<GuildSettingsRow> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO guild_settings (guild_id, level_up_announcements, updated_at)
        VALUES (?, 1, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_cleared,): (Option<String>,) =
        sqlx::query_as("SELECT cleared_fields FROM guild_settings WHERE guild_id = ?")
            .bind(guild_id as i64)
            .fetch_one(&mut *tx)
            .await?;
    let mut cleared: BTreeSet<String> = raw_cleared
        .as_deref()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    if channel_id.is_none() {
        cleared.insert("level_up_channel_id".to_string());
    } else {
        cleared.remove("level_up_channel_id");
    }
    let cleared_vec: Vec<String> = cleared.into_iter().collect();
    let cleared_json = serde_json::to_string(&cleared_vec).ok();

    sqlx::query(
        r#"
        UPDATE guild_settings
        SET level_up_announcements = ?,
            level_up_channel_id = ?,
            cleared_fields = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE guild_id = ?
        "#,
    )
    .bind(announcements)
    .bind(channel_id.map(|id| id as i64))
    .bind(&cleared_json)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    get_guild_settings(pool, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

/// Atomically update only the SAM automated digest channel and cadence without disturbing
/// other guild settings.
pub async fn update_sam_digest_settings(
    pool: &SqlitePool,
    guild_id: u64,
    report_channel_id: Option<u64>,
    cadence: &str,
) -> sqlx::Result<GuildSettingsRow> {
    let norm = normalize_sam_digest_cadence(Some(cadence));
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO guild_settings (guild_id, level_up_announcements, updated_at)
        VALUES (?, 1, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE guild_settings
        SET sam_report_channel_id = ?,
            sam_digest_cadence = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE guild_id = ?
        "#,
    )
    .bind(report_channel_id.map(|id| id as i64))
    .bind(norm)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    get_guild_settings(pool, guild_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamExclusionTarget {
    Channel,
    Category,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamExclusionMutation {
    pub changed: bool,
    pub channels: Vec<u64>,
    pub categories: Vec<u64>,
}

/// Atomically add or remove a single channel/category ID from SAM exclusions without modifying
/// any other guild settings columns or `cleared_fields`.
pub async fn mutate_sam_exclusion(
    pool: &SqlitePool,
    guild_id: u64,
    target: SamExclusionTarget,
    target_id: u64,
    add: bool,
) -> sqlx::Result<SamExclusionMutation> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        r#"
        INSERT OR IGNORE INTO guild_settings (guild_id, level_up_announcements, updated_at)
        VALUES (?, 1, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_channels, raw_categories): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT sam_excluded_channel_ids, sam_excluded_category_ids FROM guild_settings WHERE guild_id = ?",
    )
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let mut channels: BTreeSet<u64> = parse_id_json_list(raw_channels.as_deref())
        .into_iter()
        .collect();
    let mut categories: BTreeSet<u64> = parse_id_json_list(raw_categories.as_deref())
        .into_iter()
        .collect();

    let set = match target {
        SamExclusionTarget::Channel => &mut channels,
        SamExclusionTarget::Category => &mut categories,
    };
    let changed = if add {
        set.insert(target_id)
    } else {
        set.remove(&target_id)
    };

    if changed {
        let ch_vec: Vec<String> = channels.iter().map(|id| id.to_string()).collect();
        let cat_vec: Vec<String> = categories.iter().map(|id| id.to_string()).collect();
        let ch_json = serde_json::to_string(&ch_vec).unwrap_or_else(|_| "[]".to_string());
        let cat_json = serde_json::to_string(&cat_vec).unwrap_or_else(|_| "[]".to_string());

        sqlx::query(
            r#"
            UPDATE guild_settings
            SET sam_excluded_channel_ids = ?,
                sam_excluded_category_ids = ?,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            WHERE guild_id = ?
            "#,
        )
        .bind(&ch_json)
        .bind(&cat_json)
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    Ok(SamExclusionMutation {
        changed,
        channels: channels.into_iter().collect(),
        categories: categories.into_iter().collect(),
    })
}

/// Atomically add or remove a single channel/category ID from XP exclusions without modifying
/// any other guild settings columns or `cleared_fields`.
pub async fn mutate_xp_exclusion(
    pool: &SqlitePool,
    guild_id: u64,
    target: SamExclusionTarget,
    target_id: u64,
    add: bool,
) -> sqlx::Result<SamExclusionMutation> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        r#"
        INSERT OR IGNORE INTO guild_settings (guild_id, level_up_announcements, updated_at)
        VALUES (?, 1, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_channels, raw_categories): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT xp_excluded_channel_ids, xp_excluded_category_ids FROM guild_settings WHERE guild_id = ?",
    )
    .bind(guild_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let mut channels: BTreeSet<u64> = parse_id_json_list(raw_channels.as_deref())
        .into_iter()
        .collect();
    let mut categories: BTreeSet<u64> = parse_id_json_list(raw_categories.as_deref())
        .into_iter()
        .collect();

    let set = match target {
        SamExclusionTarget::Channel => &mut channels,
        SamExclusionTarget::Category => &mut categories,
    };
    let changed = if add {
        set.insert(target_id)
    } else {
        set.remove(&target_id)
    };

    if changed {
        let ch_vec: Vec<String> = channels.iter().map(|id| id.to_string()).collect();
        let cat_vec: Vec<String> = categories.iter().map(|id| id.to_string()).collect();
        let ch_json = serde_json::to_string(&ch_vec).unwrap_or_else(|_| "[]".to_string());
        let cat_json = serde_json::to_string(&cat_vec).unwrap_or_else(|_| "[]".to_string());

        sqlx::query(
            r#"
            UPDATE guild_settings
            SET xp_excluded_channel_ids = ?,
                xp_excluded_category_ids = ?,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            WHERE guild_id = ?
            "#,
        )
        .bind(&ch_json)
        .bind(&cat_json)
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    Ok(SamExclusionMutation {
        changed,
        channels: channels.into_iter().collect(),
        categories: categories.into_iter().collect(),
    })
}
