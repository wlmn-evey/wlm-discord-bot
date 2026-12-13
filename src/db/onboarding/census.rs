use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::{FromRow, PgPool};

use crate::db::{networks, privacy};
use crate::serde_snowflake;

pub(crate) mod grants;
pub use grants::{forget_removed_roles, pending_role_cleanup_count};

use super::{OnboardingError, OnboardingResult, clean_optional_emoji, validate_selection_mode};

pub const MAX_CENSUS_CATEGORIES_PER_GUILD: i64 = 15;
pub const MAX_CENSUS_OPTIONS_PER_CATEGORY: i64 = 25;

pub const DEFAULT_CENSUS_INTRO: &str = "Help us get to know you! Everything here is optional — pick what fits and we will set up any matching roles for you.";

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct CensusSettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub enabled: bool,
    pub prompt_in_welcome_dm: bool,
    pub intro_text: String,
    pub updated_at: String,
}

impl CensusSettingsRow {
    pub fn default_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            enabled: false,
            prompt_in_welcome_dm: true,
            intro_text: DEFAULT_CENSUS_INTRO.to_string(),
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct CensusCategoryRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub name: String,
    pub prompt: String,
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
pub struct CensusOptionRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub category_id: i64,
    pub label: String,
    pub description: String,
    pub emoji: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub role_id: Option<i64>,
    pub sort_order: i32,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CensusCategoryWithOptions {
    pub category: CensusCategoryRow,
    pub options: Vec<CensusOptionRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CensusOptionAggregateDto {
    pub option_id: i64,
    pub label: String,
    pub response_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CensusCategoryAggregateDto {
    pub category_id: i64,
    pub name: String,
    pub unique_respondents: i64,
    pub options: Vec<CensusOptionAggregateDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CensusAggregateSummary {
    pub total_unique_respondents: i64,
    pub categories: Vec<CensusCategoryAggregateDto>,
}

#[derive(Debug, Clone)]
pub struct UpdateCensusSettingsInput {
    pub enabled: bool,
    pub prompt_in_welcome_dm: bool,
    pub intro_text: String,
}

#[derive(Debug, Clone)]
pub struct UpsertCensusCategoryInput {
    pub name: String,
    pub prompt: String,
    pub selection_mode: String,
    pub max_selections: i32,
    pub sort_order: i32,
    pub is_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct UpsertCensusOptionInput {
    pub label: String,
    pub description: String,
    pub emoji: Option<String>,
    pub role_id: Option<u64>,
    pub sort_order: i32,
}

pub async fn get_settings(pool: &PgPool, guild_id: u64) -> OnboardingResult<CensusSettingsRow> {
    let row: Option<CensusSettingsRow> = sqlx::query_as(
        "SELECT guild_id, enabled, prompt_in_welcome_dm, intro_text, updated_at
         FROM onboarding_census_settings
         WHERE guild_id = $1",
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    Ok(row.unwrap_or_else(|| CensusSettingsRow::default_for(guild_id)))
}

pub async fn upsert_settings(
    pool: &PgPool,
    guild_id: u64,
    input: &UpdateCensusSettingsInput,
) -> OnboardingResult<CensusSettingsRow> {
    let intro = input.intro_text.trim().to_string();
    if intro.chars().count() > 500 {
        return Err(OnboardingError::Validation(
            "Census intro text must be 500 characters or fewer.".into(),
        ));
    }
    let final_intro = if intro.is_empty() {
        DEFAULT_CENSUS_INTRO.to_string()
    } else {
        intro
    };

    let row: CensusSettingsRow = sqlx::query_as(
        "INSERT INTO onboarding_census_settings (guild_id, enabled, prompt_in_welcome_dm, intro_text, updated_at)
         VALUES ($1, $2, $3, $4, utc_now_iso())
         ON CONFLICT (guild_id) DO UPDATE SET
             enabled = EXCLUDED.enabled,
             prompt_in_welcome_dm = EXCLUDED.prompt_in_welcome_dm,
             intro_text = EXCLUDED.intro_text,
             updated_at = utc_now_iso()
         RETURNING guild_id, enabled, prompt_in_welcome_dm, intro_text, updated_at",
    )
    .bind(guild_id as i64)
    .bind(input.enabled)
    .bind(input.prompt_in_welcome_dm)
    .bind(&final_intro)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

fn validate_category_input(
    input: &UpsertCensusCategoryInput,
) -> OnboardingResult<(String, String, String, i32)> {
    let name = input.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(OnboardingError::Validation(
            "Census category name must be between 1 and 80 characters.".into(),
        ));
    }
    let prompt = input.prompt.trim().to_string();
    if prompt.chars().count() > 200 {
        return Err(OnboardingError::Validation(
            "Census category prompt must be 200 characters or fewer.".into(),
        ));
    }
    let (mode, max_sel) = validate_selection_mode(&input.selection_mode, input.max_selections)?;
    Ok((name, prompt, mode, max_sel))
}

fn validate_option_input(
    input: &UpsertCensusOptionInput,
) -> OnboardingResult<(String, String, Option<String>, Option<i64>)> {
    let label = input.label.trim().to_string();
    if label.is_empty() || label.chars().count() > 80 {
        return Err(OnboardingError::Validation(
            "Census option label must be between 1 and 80 characters.".into(),
        ));
    }
    let description = input.description.trim().to_string();
    if description.chars().count() > 100 {
        return Err(OnboardingError::Validation(
            "Census option description must be 100 characters or fewer.".into(),
        ));
    }
    let emoji = clean_optional_emoji(input.emoji.as_deref())?;
    let role_id = match input.role_id {
        None => None,
        Some(0) => {
            return Err(OnboardingError::Validation(
                "Invalid Discord role ID.".into(),
            ));
        }
        Some(r) if r > i64::MAX as u64 => {
            return Err(OnboardingError::Validation(
                "Invalid Discord role ID.".into(),
            ));
        }
        Some(r) => Some(r as i64),
    };
    Ok((label, description, emoji, role_id))
}

pub async fn list_categories_with_options(
    pool: &PgPool,
    guild_id: u64,
    enabled_only: bool,
) -> OnboardingResult<Vec<CensusCategoryWithOptions>> {
    let categories: Vec<CensusCategoryRow> = if enabled_only {
        sqlx::query_as(
            "SELECT id, guild_id, name, prompt, selection_mode, max_selections, sort_order,
                    is_enabled, created_by, created_at, updated_at
             FROM onboarding_census_categories
             WHERE guild_id = $1 AND is_enabled = TRUE
             ORDER BY sort_order ASC, id ASC",
        )
        .bind(guild_id as i64)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, guild_id, name, prompt, selection_mode, max_selections, sort_order,
                    is_enabled, created_by, created_at, updated_at
             FROM onboarding_census_categories
             WHERE guild_id = $1
             ORDER BY sort_order ASC, id ASC",
        )
        .bind(guild_id as i64)
        .fetch_all(pool)
        .await?
    };

    if categories.is_empty() {
        return Ok(Vec::new());
    }

    let options: Vec<CensusOptionRow> = sqlx::query_as(
        "SELECT id, guild_id, category_id, label, description, emoji, role_id, sort_order, created_at
         FROM onboarding_census_options
         WHERE guild_id = $1
         ORDER BY sort_order ASC, id ASC",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    let mut by_cat: HashMap<i64, Vec<CensusOptionRow>> = HashMap::new();
    for opt in options {
        by_cat.entry(opt.category_id).or_default().push(opt);
    }

    Ok(categories
        .into_iter()
        .map(|category| {
            let opts = by_cat.remove(&category.id).unwrap_or_default();
            CensusCategoryWithOptions {
                category,
                options: opts,
            }
        })
        .collect())
}

pub async fn get_category_with_options(
    pool: &PgPool,
    guild_id: u64,
    category_id: i64,
) -> OnboardingResult<Option<CensusCategoryWithOptions>> {
    let category: Option<CensusCategoryRow> = sqlx::query_as(
        "SELECT id, guild_id, name, prompt, selection_mode, max_selections, sort_order,
                is_enabled, created_by, created_at, updated_at
         FROM onboarding_census_categories
         WHERE guild_id = $1 AND id = $2",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .fetch_optional(pool)
    .await?;

    let Some(category) = category else {
        return Ok(None);
    };

    let options: Vec<CensusOptionRow> = sqlx::query_as(
        "SELECT id, guild_id, category_id, label, description, emoji, role_id, sort_order, created_at
         FROM onboarding_census_options
         WHERE guild_id = $1 AND category_id = $2
         ORDER BY sort_order ASC, id ASC",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .fetch_all(pool)
    .await?;

    Ok(Some(CensusCategoryWithOptions { category, options }))
}

pub async fn create_category(
    pool: &PgPool,
    guild_id: u64,
    created_by: Option<u64>,
    input: &UpsertCensusCategoryInput,
) -> OnboardingResult<CensusCategoryRow> {
    let (name, prompt, mode, max_sel) = validate_category_input(input)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('census_categories'), hashtext($1::text))")
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM onboarding_census_categories WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_one(&mut *tx)
            .await?;
    if count.0 >= MAX_CENSUS_CATEGORIES_PER_GUILD {
        return Err(OnboardingError::Validation(format!(
            "You can configure at most {MAX_CENSUS_CATEGORIES_PER_GUILD} census categories per server."
        )));
    }

    let row: CensusCategoryRow = sqlx::query_as(
        "INSERT INTO onboarding_census_categories
            (guild_id, name, prompt, selection_mode, max_selections, sort_order, is_enabled, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING id, guild_id, name, prompt, selection_mode, max_selections, sort_order,
                   is_enabled, created_by, created_at, updated_at",
    )
    .bind(guild_id as i64)
    .bind(&name)
    .bind(&prompt)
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

pub async fn update_category(
    pool: &PgPool,
    guild_id: u64,
    category_id: i64,
    input: &UpsertCensusCategoryInput,
) -> OnboardingResult<CensusCategoryRow> {
    let (name, prompt, mode, max_sel) = validate_category_input(input)?;
    let row: Option<CensusCategoryRow> = sqlx::query_as(
        "UPDATE onboarding_census_categories
         SET name = $3,
             prompt = $4,
             selection_mode = $5,
             max_selections = $6,
             sort_order = $7,
             is_enabled = $8,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND id = $2
         RETURNING id, guild_id, name, prompt, selection_mode, max_selections, sort_order,
                   is_enabled, created_by, created_at, updated_at",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .bind(&name)
    .bind(&prompt)
    .bind(&mode)
    .bind(max_sel)
    .bind(input.sort_order)
    .bind(input.is_enabled)
    .fetch_optional(pool)
    .await?;

    row.ok_or_else(|| OnboardingError::NotFound("Census category not found.".into()))
}

pub async fn delete_category(
    pool: &PgPool,
    guild_id: u64,
    category_id: i64,
) -> OnboardingResult<bool> {
    let res =
        sqlx::query("DELETE FROM onboarding_census_categories WHERE guild_id = $1 AND id = $2")
            .bind(guild_id as i64)
            .bind(category_id)
            .execute(pool)
            .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn add_option(
    pool: &PgPool,
    guild_id: u64,
    category_id: i64,
    input: &UpsertCensusOptionInput,
) -> OnboardingResult<CensusOptionRow> {
    let (label, description, emoji, role_id) = validate_option_input(input)?;
    let mut tx = pool.begin().await?;

    let exists: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM onboarding_census_categories WHERE guild_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Err(OnboardingError::NotFound(
            "Census category not found.".into(),
        ));
    }

    let count: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM onboarding_census_options WHERE guild_id = $1 AND category_id = $2",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .fetch_one(&mut *tx)
    .await?;
    if count.0 >= MAX_CENSUS_OPTIONS_PER_CATEGORY {
        return Err(OnboardingError::Validation(format!(
            "Discord select menus support at most {MAX_CENSUS_OPTIONS_PER_CATEGORY} options per census category."
        )));
    }

    let row: CensusOptionRow = sqlx::query_as(
        "INSERT INTO onboarding_census_options
            (guild_id, category_id, label, description, emoji, role_id, sort_order)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING id, guild_id, category_id, label, description, emoji, role_id, sort_order, created_at",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .bind(&label)
    .bind(&description)
    .bind(&emoji)
    .bind(role_id)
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
    input: &UpsertCensusOptionInput,
) -> OnboardingResult<CensusOptionRow> {
    let (label, description, emoji, role_id) = validate_option_input(input)?;
    let row: Option<CensusOptionRow> = sqlx::query_as(
        "UPDATE onboarding_census_options
         SET label = $3,
             description = $4,
             emoji = $5,
             role_id = $6,
             sort_order = $7
         WHERE guild_id = $1 AND id = $2
         RETURNING id, guild_id, category_id, label, description, emoji, role_id, sort_order, created_at",
    )
    .bind(guild_id as i64)
    .bind(option_id)
    .bind(&label)
    .bind(&description)
    .bind(&emoji)
    .bind(role_id)
    .bind(input.sort_order)
    .fetch_optional(pool)
    .await?;

    row.ok_or_else(|| OnboardingError::NotFound("Census option not found.".into()))
}

pub async fn delete_option(pool: &PgPool, guild_id: u64, option_id: i64) -> OnboardingResult<bool> {
    let res = sqlx::query("DELETE FROM onboarding_census_options WHERE guild_id = $1 AND id = $2")
        .bind(guild_id as i64)
        .bind(option_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn get_member_selected_option_ids(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<HashSet<i64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT option_id
         FROM onboarding_census_responses
         WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// Bind a picker to the current consent and restriction history. An old picker
/// must not become writable again after a pause followed by explicit reactivation.
async fn privacy_revision(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &str,
    user_id: u64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT hashtextextended(
            $1::text || ':' || COALESCE((
              SELECT MAX(id) FROM privacy_consents
              WHERE scope_key = $1 AND user_id = $2 AND consent_type = 'census_data'
            ), 0)::text || ':' || COALESCE((
              SELECT MAX(id) FROM processing_restrictions
              WHERE scope_key = $1 AND user_id = $2 AND restriction_type = 'census_data'
            ), 0)::text, 0)",
    )
    .bind(scope)
    .bind(user_id as i64)
    .fetch_one(&mut **tx)
    .await
}

pub async fn picker_snapshot(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<(HashSet<i64>, i64)> {
    let mut tx = pool.begin().await?;
    privacy::lock_member_privacy(&mut tx, user_id).await?;
    let scope = networks::resolve_privacy_scope_key_in_tx(&mut tx, guild_id).await?;
    let revision = privacy_revision(&mut tx, &scope, user_id).await?;
    let ids = sqlx::query_scalar::<_, i64>(
        "SELECT option_id FROM onboarding_census_responses WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((ids.into_iter().collect(), revision))
}

/// Atomically replace a member's selections for one census category inside a single transaction
/// with its consent grant. All privacy mutations and erasure take the same member lock.
/// A submission may record the first consent, but can never lift an active pause.
pub async fn replace_member_category_responses(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    category_id: i64,
    option_ids: &[i64],
) -> OnboardingResult<Vec<i64>> {
    replace_responses_at_revision(pool, guild_id, user_id, category_id, option_ids, None).await
}

pub async fn replace_responses_at_revision(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    category_id: i64,
    option_ids: &[i64],
    expected_revision: Option<i64>,
) -> OnboardingResult<Vec<i64>> {
    let mut tx = pool.begin().await?;
    privacy::lock_member_privacy(&mut tx, user_id).await?;
    let scope = networks::resolve_privacy_scope_key_in_tx(&mut tx, guild_id).await?;
    if privacy::restrictions::is_restricted_in_tx(&mut tx, &scope, user_id, "census_data")
        .await
        .map_err(|e| OnboardingError::Database(e.to_string()))?
    {
        return Err(OnboardingError::Conflict(
            "Census data is paused. Re-enable it in Privacy Settings before submitting a new answer.".into(),
        ));
    }

    if let Some(expected) = expected_revision
        && privacy_revision(&mut tx, &scope, user_id).await? != expected
    {
        return Err(OnboardingError::Conflict(
            "Your privacy settings changed. Reopen `/census` before submitting a new answer."
                .into(),
        ));
    }

    let category: Option<CensusCategoryRow> = sqlx::query_as(
        "SELECT id, guild_id, name, prompt, selection_mode, max_selections, sort_order,
                is_enabled, created_by, created_at, updated_at
         FROM onboarding_census_categories
         WHERE guild_id = $1 AND id = $2
         FOR SHARE",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(category) = category else {
        return Err(OnboardingError::NotFound(
            "Census category not found.".into(),
        ));
    };
    if !category.is_enabled {
        return Err(OnboardingError::Validation(
            "That census category is currently disabled.".into(),
        ));
    }

    let option_rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT id
         FROM onboarding_census_options
         WHERE guild_id = $1 AND category_id = $2 FOR SHARE",
    )
    .bind(guild_id as i64)
    .bind(category_id)
    .fetch_all(&mut *tx)
    .await?;

    let valid_ids: HashSet<i64> = option_rows.into_iter().map(|(id,)| id).collect();
    let mut deduped: Vec<i64> = Vec::new();
    let mut seen = HashSet::new();
    for &oid in option_ids {
        if !valid_ids.contains(&oid) {
            return Err(OnboardingError::Validation(
                "One or more selected options do not belong to this category.".into(),
            ));
        }
        if seen.insert(oid) {
            deduped.push(oid);
        }
    }

    let max_allowed = if category.selection_mode == "single" {
        1
    } else {
        category.max_selections.max(1) as usize
    };
    if deduped.len() > max_allowed {
        return Err(OnboardingError::Validation(format!(
            "You can choose at most {max_allowed} option(s) in this category."
        )));
    }

    if !deduped.is_empty() {
        sqlx::query(
            "INSERT INTO privacy_consents (scope_key, user_id, consent_type, source)
             VALUES ($1, $2, 'census_data', 'onboarding')
             ON CONFLICT (scope_key, user_id, consent_type) WHERE revoked_at IS NULL DO NOTHING",
        )
        .bind(&scope)
        .bind(user_id as i64)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        "DELETE FROM onboarding_census_responses
         WHERE guild_id = $1 AND user_id = $2 AND category_id = $3",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(category_id)
    .execute(&mut *tx)
    .await?;

    for &oid in &deduped {
        sqlx::query(
            "INSERT INTO onboarding_census_responses (guild_id, user_id, category_id, option_id)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (guild_id, user_id, category_id, option_id) DO NOTHING",
        )
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .bind(category_id)
        .bind(oid)
        .execute(&mut *tx)
        .await?;
    }

    grants::queue_unused_in_tx(&mut tx, user_id as i64, Some(&[guild_id as i64])).await?;
    tx.commit().await?;
    Ok(deduped)
}

/// Delete all census responses for `(guild_id, user_id)` and return the distinct Discord `role_id`s
/// that were mapped. Mapping alone does not establish ownership. Only the durable
/// queue of bot-assigned grants is authorized to remove roles.
pub async fn clear_member_responses(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<(u64, Vec<u64>)> {
    let mut tx = pool.begin().await?;
    privacy::lock_member_privacy(&mut tx, user_id).await?;
    let mapped_roles: Vec<(Option<i64>,)> = sqlx::query_as(
        "SELECT DISTINCT o.role_id
         FROM onboarding_census_responses r
         JOIN onboarding_census_options o ON o.id = r.option_id
         WHERE r.guild_id = $1 AND r.user_id = $2 AND o.role_id IS NOT NULL",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_all(&mut *tx)
    .await?;

    let deleted =
        sqlx::query("DELETE FROM onboarding_census_responses WHERE guild_id = $1 AND user_id = $2")
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .execute(&mut *tx)
            .await?
            .rows_affected();

    grants::queue_unused_in_tx(&mut tx, user_id as i64, Some(&[guild_id as i64])).await?;
    tx.commit().await?;

    let roles = mapped_roles
        .into_iter()
        .filter_map(|(r,)| r.and_then(|v| (v > 0).then_some(v as u64)))
        .collect();
    Ok((deleted, roles))
}

/// Anonymized aggregate census breakdown per category/option (zero individual user IDs exposed).
pub async fn get_aggregate_summary(
    pool: &PgPool,
    guild_id: u64,
) -> OnboardingResult<CensusAggregateSummary> {
    let total: (i64,) = sqlx::query_as(
        "SELECT COUNT(DISTINCT user_id) FROM onboarding_census_responses WHERE guild_id = $1",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    let cat_counts: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT category_id, COUNT(DISTINCT user_id)
         FROM onboarding_census_responses
         WHERE guild_id = $1
         GROUP BY category_id",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    let cat_count_map: HashMap<i64, i64> = cat_counts.into_iter().collect();

    let opt_counts: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT option_id, COUNT(*)
         FROM onboarding_census_responses
         WHERE guild_id = $1
         GROUP BY option_id",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    let opt_count_map: HashMap<i64, i64> = opt_counts.into_iter().collect();

    let all = list_categories_with_options(pool, guild_id, false).await?;
    let categories = all
        .into_iter()
        .map(|entry| CensusCategoryAggregateDto {
            category_id: entry.category.id,
            name: entry.category.name,
            unique_respondents: cat_count_map.get(&entry.category.id).copied().unwrap_or(0),
            options: entry
                .options
                .into_iter()
                .map(|o| CensusOptionAggregateDto {
                    option_id: o.id,
                    label: o.label,
                    response_count: opt_count_map.get(&o.id).copied().unwrap_or(0),
                })
                .collect(),
        })
        .collect();

    Ok(CensusAggregateSummary {
        total_unique_respondents: total.0,
        categories,
    })
}
