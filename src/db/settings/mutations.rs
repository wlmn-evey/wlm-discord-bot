use std::collections::BTreeSet;

use sqlx::PgPool;

use super::{
    GuildSettingsRow, get_guild_settings, normalize_sam_digest_cadence, parse_id_json_list,
};

/// Persist the auto-created or admin-selected `🍅 Splatted` role ID without disturbing other fields.
pub async fn set_tomato_splatted_role_id(
    pool: &PgPool,
    guild_id: u64,
    role_id: Option<u64>,
    mark_cleared: bool,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO guild_settings (guild_id, updated_at)
        VALUES ($1, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_cleared,): (Option<String>,) =
        sqlx::query_as("SELECT cleared_fields FROM guild_settings WHERE guild_id = $1 FOR UPDATE")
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
        SET tomato_splatted_role_id = $1,
            tomato_splatted_role_enabled = CASE
                WHEN $1 IS NOT NULL THEN TRUE
                WHEN $4 THEN FALSE
                ELSE tomato_splatted_role_enabled
            END,
            cleared_fields = $2,
            updated_at = utc_now_iso()
        WHERE guild_id = $3
        "#,
    )
    .bind(role_id.map(|id| id as i64))
    .bind(&cleared_json)
    .bind(guild_id as i64)
    .bind(mark_cleared)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Atomically update only the level-up announcement toggle and channel (preserving other settings).
pub async fn update_level_up_settings(
    pool: &PgPool,
    guild_id: u64,
    announcements: bool,
    channel_id: Option<u64>,
) -> sqlx::Result<GuildSettingsRow> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO guild_settings (guild_id, updated_at)
        VALUES ($1, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_cleared,): (Option<String>,) =
        sqlx::query_as("SELECT cleared_fields FROM guild_settings WHERE guild_id = $1 FOR UPDATE")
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
        SET level_up_announcements = $1,
            level_up_channel_id = $2,
            cleared_fields = $3,
            updated_at = utc_now_iso()
        WHERE guild_id = $4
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
/// other guild settings, maintaining `"sam_report_channel_id"` in `cleared_fields` under lock.
pub async fn update_sam_digest_settings(
    pool: &PgPool,
    guild_id: u64,
    report_channel_id: Option<u64>,
    cadence: &str,
) -> sqlx::Result<GuildSettingsRow> {
    let norm = normalize_sam_digest_cadence(Some(cadence));
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO guild_settings (guild_id, updated_at)
        VALUES ($1, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_cleared,): (Option<String>,) =
        sqlx::query_as("SELECT cleared_fields FROM guild_settings WHERE guild_id = $1 FOR UPDATE")
            .bind(guild_id as i64)
            .fetch_one(&mut *tx)
            .await?;
    let mut cleared: BTreeSet<String> = raw_cleared
        .as_deref()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    if report_channel_id.is_none() {
        cleared.insert("sam_report_channel_id".to_string());
    } else {
        cleared.remove("sam_report_channel_id");
    }
    let cleared_vec: Vec<String> = cleared.into_iter().collect();
    let cleared_json = serde_json::to_string(&cleared_vec).ok();

    sqlx::query(
        r#"
        UPDATE guild_settings
        SET sam_report_channel_id = $1,
            sam_digest_cadence = $2,
            cleared_fields = $3,
            updated_at = utc_now_iso()
        WHERE guild_id = $4
        "#,
    )
    .bind(report_channel_id.map(|id| id as i64))
    .bind(norm)
    .bind(&cleared_json)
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
    pool: &PgPool,
    guild_id: u64,
    target: SamExclusionTarget,
    target_id: u64,
    add: bool,
) -> sqlx::Result<SamExclusionMutation> {
    mutate_exclusion_columns(
        pool,
        guild_id,
        "SELECT sam_excluded_channel_ids, sam_excluded_category_ids FROM guild_settings WHERE guild_id = $1 FOR UPDATE",
        "UPDATE guild_settings SET sam_excluded_channel_ids = $1, sam_excluded_category_ids = $2, updated_at = utc_now_iso() WHERE guild_id = $3",
        target,
        target_id,
        add,
    )
    .await
}

/// Atomically add or remove a single channel/category ID from XP exclusions without modifying
/// any other guild settings columns or `cleared_fields`.
pub async fn mutate_xp_exclusion(
    pool: &PgPool,
    guild_id: u64,
    target: SamExclusionTarget,
    target_id: u64,
    add: bool,
) -> sqlx::Result<SamExclusionMutation> {
    mutate_exclusion_columns(
        pool,
        guild_id,
        "SELECT xp_excluded_channel_ids, xp_excluded_category_ids FROM guild_settings WHERE guild_id = $1 FOR UPDATE",
        "UPDATE guild_settings SET xp_excluded_channel_ids = $1, xp_excluded_category_ids = $2, updated_at = utc_now_iso() WHERE guild_id = $3",
        target,
        target_id,
        add,
    )
    .await
}

async fn mutate_exclusion_columns(
    pool: &PgPool,
    guild_id: u64,
    select_sql: &'static str,
    update_sql: &'static str,
    target: SamExclusionTarget,
    target_id: u64,
    add: bool,
) -> sqlx::Result<SamExclusionMutation> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        r#"
        INSERT INTO guild_settings (guild_id, updated_at)
        VALUES ($1, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    let (raw_channels, raw_categories): (Option<String>, Option<String>) =
        sqlx::query_as(select_sql)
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

        sqlx::query(update_sql)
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

/// Atomically persist or clear a guild's customized Discord bot server nickname
/// without disturbing any other settings columns.
pub async fn set_bot_nickname(
    pool: &PgPool,
    guild_id: u64,
    nickname: Option<&str>,
) -> sqlx::Result<()> {
    let clean_nick = nickname.map(str::trim).filter(|s| !s.is_empty());

    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO guild_settings (guild_id, updated_at)
        VALUES ($1, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query("SELECT guild_id FROM guild_settings WHERE guild_id = $1 FOR UPDATE")
        .bind(guild_id as i64)
        .fetch_one(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE guild_settings
        SET bot_nickname = $1,
            updated_at = utc_now_iso()
        WHERE guild_id = $2
        "#,
    )
    .bind(clean_nick)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Fetch all non-empty customized per-guild bot nicknames keyed by `guild_id`.
pub async fn list_bot_nicknames(
    pool: &PgPool,
) -> sqlx::Result<std::collections::HashMap<u64, String>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT guild_id, bot_nickname FROM guild_settings WHERE bot_nickname IS NOT NULL AND TRIM(bot_nickname) <> ''",
    )
    .fetch_all(pool)
    .await?;

    let mut out = std::collections::HashMap::with_capacity(rows.len());
    for (raw_gid, nick) in rows {
        if let Some(nz) = crate::serde_snowflake::from_db_id(raw_gid) {
            let trimmed = nick.trim();
            if !trimmed.is_empty() {
                out.insert(nz.get(), trimmed.to_string());
            }
        }
    }
    Ok(out)
}
