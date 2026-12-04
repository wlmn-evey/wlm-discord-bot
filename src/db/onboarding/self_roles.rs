use serde::Serialize;
use sqlx::{FromRow, PgPool};

use crate::serde_snowflake;

use super::{OnboardingError, OnboardingResult, clean_optional_emoji, validate_selection_mode};

pub const MAX_SELF_ROLE_GROUPS_PER_GUILD: i64 = 25;
pub const MAX_SELF_ROLE_OPTIONS_PER_GROUP: i64 = 25;

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SelfRoleGroupRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub name: String,
    pub description: String,
    pub selection_mode: String,
    pub max_selections: i32,
    pub sort_order: i32,
    pub is_enabled: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub created_by: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct SelfRoleOptionRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub group_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub role_id: i64,
    pub label: String,
    pub description: String,
    pub emoji: Option<String>,
    pub sort_order: i32,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SelfRoleGroupWithOptions {
    pub group: SelfRoleGroupRow,
    pub options: Vec<SelfRoleOptionRow>,
}

#[derive(Debug, Clone)]
pub struct UpsertSelfRoleGroupInput {
    pub name: String,
    pub description: String,
    pub selection_mode: String,
    pub max_selections: i32,
    pub sort_order: i32,
    pub is_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct UpsertSelfRoleOptionInput {
    pub role_id: u64,
    pub label: String,
    pub description: String,
    pub emoji: Option<String>,
    pub sort_order: i32,
}

fn validate_group_input(
    input: &UpsertSelfRoleGroupInput,
) -> OnboardingResult<(String, String, String, i32)> {
    let name = input.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(OnboardingError::Validation(
            "Group name must be between 1 and 80 characters.".into(),
        ));
    }
    let description = input.description.trim().to_string();
    if description.chars().count() > 300 {
        return Err(OnboardingError::Validation(
            "Group description must be 300 characters or fewer.".into(),
        ));
    }
    let (mode, max_sel) = validate_selection_mode(&input.selection_mode, input.max_selections)?;
    Ok((name, description, mode, max_sel))
}

fn validate_option_input(
    input: &UpsertSelfRoleOptionInput,
) -> OnboardingResult<(i64, String, String, Option<String>)> {
    if input.role_id == 0 || input.role_id > i64::MAX as u64 {
        return Err(OnboardingError::Validation(
            "Invalid Discord role ID.".into(),
        ));
    }
    let label = input.label.trim().to_string();
    if label.is_empty() || label.chars().count() > 80 {
        return Err(OnboardingError::Validation(
            "Role option label must be between 1 and 80 characters.".into(),
        ));
    }
    let description = input.description.trim().to_string();
    if description.chars().count() > 100 {
        return Err(OnboardingError::Validation(
            "Role option description must be 100 characters or fewer.".into(),
        ));
    }
    let emoji = clean_optional_emoji(input.emoji.as_deref())?;
    Ok((input.role_id as i64, label, description, emoji))
}

pub async fn list_groups_with_options(
    pool: &PgPool,
    guild_id: u64,
    enabled_only: bool,
) -> OnboardingResult<Vec<SelfRoleGroupWithOptions>> {
    let groups: Vec<SelfRoleGroupRow> = if enabled_only {
        sqlx::query_as(
            "SELECT id, guild_id, name, description, selection_mode, max_selections, sort_order,
                    is_enabled, created_by, created_at, updated_at
             FROM self_role_groups
             WHERE guild_id = $1 AND is_enabled = TRUE
             ORDER BY sort_order ASC, id ASC",
        )
        .bind(guild_id as i64)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, guild_id, name, description, selection_mode, max_selections, sort_order,
                    is_enabled, created_by, created_at, updated_at
             FROM self_role_groups
             WHERE guild_id = $1
             ORDER BY sort_order ASC, id ASC",
        )
        .bind(guild_id as i64)
        .fetch_all(pool)
        .await?
    };

    if groups.is_empty() {
        return Ok(Vec::new());
    }

    let options: Vec<SelfRoleOptionRow> = sqlx::query_as(
        "SELECT id, guild_id, group_id, role_id, label, description, emoji, sort_order, created_at
         FROM self_role_options
         WHERE guild_id = $1
         ORDER BY sort_order ASC, id ASC",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    let mut by_group: std::collections::HashMap<i64, Vec<SelfRoleOptionRow>> =
        std::collections::HashMap::new();
    for opt in options {
        by_group.entry(opt.group_id).or_default().push(opt);
    }

    Ok(groups
        .into_iter()
        .map(|group| {
            let opts = by_group.remove(&group.id).unwrap_or_default();
            SelfRoleGroupWithOptions {
                group,
                options: opts,
            }
        })
        .collect())
}

pub async fn get_group_with_options(
    pool: &PgPool,
    guild_id: u64,
    group_id: i64,
) -> OnboardingResult<Option<SelfRoleGroupWithOptions>> {
    let group: Option<SelfRoleGroupRow> = sqlx::query_as(
        "SELECT id, guild_id, name, description, selection_mode, max_selections, sort_order,
                is_enabled, created_by, created_at, updated_at
         FROM self_role_groups
         WHERE guild_id = $1 AND id = $2",
    )
    .bind(guild_id as i64)
    .bind(group_id)
    .fetch_optional(pool)
    .await?;

    let Some(group) = group else {
        return Ok(None);
    };

    let options: Vec<SelfRoleOptionRow> = sqlx::query_as(
        "SELECT id, guild_id, group_id, role_id, label, description, emoji, sort_order, created_at
         FROM self_role_options
         WHERE guild_id = $1 AND group_id = $2
         ORDER BY sort_order ASC, id ASC",
    )
    .bind(guild_id as i64)
    .bind(group_id)
    .fetch_all(pool)
    .await?;

    Ok(Some(SelfRoleGroupWithOptions { group, options }))
}

pub async fn create_group(
    pool: &PgPool,
    guild_id: u64,
    created_by: Option<u64>,
    input: &UpsertSelfRoleGroupInput,
) -> OnboardingResult<SelfRoleGroupRow> {
    let (name, description, mode, max_sel) = validate_group_input(input)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('self_role_groups'), hashtext($1::text))")
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM self_role_groups WHERE guild_id = $1")
        .bind(guild_id as i64)
        .fetch_one(&mut *tx)
        .await?;
    if count.0 >= MAX_SELF_ROLE_GROUPS_PER_GUILD {
        return Err(OnboardingError::Validation(format!(
            "You can configure at most {MAX_SELF_ROLE_GROUPS_PER_GUILD} self-role groups per server."
        )));
    }

    let row: SelfRoleGroupRow = sqlx::query_as(
        "INSERT INTO self_role_groups
            (guild_id, name, description, selection_mode, max_selections, sort_order, is_enabled, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING id, guild_id, name, description, selection_mode, max_selections, sort_order,
                   is_enabled, created_by, created_at, updated_at",
    )
    .bind(guild_id as i64)
    .bind(&name)
    .bind(&description)
    .bind(&mode)
    .bind(max_sel)
    .bind(input.sort_order)
    .bind(input.is_enabled)
    .bind(created_by.map(|v| v as i64))
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

pub async fn update_group(
    pool: &PgPool,
    guild_id: u64,
    group_id: i64,
    input: &UpsertSelfRoleGroupInput,
) -> OnboardingResult<SelfRoleGroupRow> {
    let (name, description, mode, max_sel) = validate_group_input(input)?;
    let row: Option<SelfRoleGroupRow> = sqlx::query_as(
        "UPDATE self_role_groups
         SET name = $3,
             description = $4,
             selection_mode = $5,
             max_selections = $6,
             sort_order = $7,
             is_enabled = $8,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND id = $2
         RETURNING id, guild_id, name, description, selection_mode, max_selections, sort_order,
                   is_enabled, created_by, created_at, updated_at",
    )
    .bind(guild_id as i64)
    .bind(group_id)
    .bind(&name)
    .bind(&description)
    .bind(&mode)
    .bind(max_sel)
    .bind(input.sort_order)
    .bind(input.is_enabled)
    .fetch_optional(pool)
    .await?;

    row.ok_or_else(|| OnboardingError::NotFound("Self-role group not found.".into()))
}

pub async fn delete_group(pool: &PgPool, guild_id: u64, group_id: i64) -> OnboardingResult<bool> {
    let res = sqlx::query("DELETE FROM self_role_groups WHERE guild_id = $1 AND id = $2")
        .bind(guild_id as i64)
        .bind(group_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn add_option(
    pool: &PgPool,
    guild_id: u64,
    group_id: i64,
    input: &UpsertSelfRoleOptionInput,
) -> OnboardingResult<SelfRoleOptionRow> {
    let (role_id, label, description, emoji) = validate_option_input(input)?;
    let mut tx = pool.begin().await?;

    let exists: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM self_role_groups WHERE guild_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(group_id)
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Err(OnboardingError::NotFound(
            "Self-role group not found.".into(),
        ));
    }

    let count: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM self_role_options WHERE guild_id = $1 AND group_id = $2",
    )
    .bind(guild_id as i64)
    .bind(group_id)
    .fetch_one(&mut *tx)
    .await?;
    if count.0 >= MAX_SELF_ROLE_OPTIONS_PER_GROUP {
        return Err(OnboardingError::Validation(format!(
            "Discord select menus support at most {MAX_SELF_ROLE_OPTIONS_PER_GROUP} options per group."
        )));
    }

    let row: SelfRoleOptionRow = sqlx::query_as(
        "INSERT INTO self_role_options
            (guild_id, group_id, role_id, label, description, emoji, sort_order)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING id, guild_id, group_id, role_id, label, description, emoji, sort_order, created_at",
    )
    .bind(guild_id as i64)
    .bind(group_id)
    .bind(role_id)
    .bind(&label)
    .bind(&description)
    .bind(&emoji)
    .bind(input.sort_order)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

pub async fn update_option(
    pool: &PgPool,
    guild_id: u64,
    option_id: i64,
    input: &UpsertSelfRoleOptionInput,
) -> OnboardingResult<SelfRoleOptionRow> {
    let (role_id, label, description, emoji) = validate_option_input(input)?;
    let row: Option<SelfRoleOptionRow> = sqlx::query_as(
        "UPDATE self_role_options
         SET role_id = $3,
             label = $4,
             description = $5,
             emoji = $6,
             sort_order = $7
         WHERE guild_id = $1 AND id = $2
         RETURNING id, guild_id, group_id, role_id, label, description, emoji, sort_order, created_at",
    )
    .bind(guild_id as i64)
    .bind(option_id)
    .bind(role_id)
    .bind(&label)
    .bind(&description)
    .bind(&emoji)
    .bind(input.sort_order)
    .fetch_optional(pool)
    .await?;

    row.ok_or_else(|| OnboardingError::NotFound("Self-role option not found.".into()))
}

pub async fn delete_option(pool: &PgPool, guild_id: u64, option_id: i64) -> OnboardingResult<bool> {
    let res = sqlx::query("DELETE FROM self_role_options WHERE guild_id = $1 AND id = $2")
        .bind(guild_id as i64)
        .bind(option_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}
