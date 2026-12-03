use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::serde_snowflake::{self, from_db_id, truncate_chars};

/// Return the canonical isolated scope key for a single Discord guild.
pub fn guild_scope_key(guild_id: u64) -> String {
    format!("guild:{guild_id}")
}

/// Return the canonical shared scope key for a Community Network.
pub fn network_scope_key(network_id: i64) -> String {
    format!("net:{network_id}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkError {
    Validation(String),
    NotFound(String),
    Conflict(String),
    Database(String),
}

impl std::fmt::Display for NetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) | Self::NotFound(m) | Self::Conflict(m) | Self::Database(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for NetworkError {}

impl From<sqlx::Error> for NetworkError {
    fn from(err: sqlx::Error) -> Self {
        if let sqlx::Error::Database(ref db_err) = err
            && db_err.code().as_deref() == Some("23505")
        {
            return Self::Conflict(
                "A Community Network with that slug already exists.".to_string(),
            );
        }
        Self::Database(err.to_string())
    }
}

pub type NetworkResult<T> = Result<T, NetworkError>;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CommunityNetworkRow {
    pub id: i64,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub created_by: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateNetworkInput {
    pub name: String,
    pub slug: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub share_tomato_economy: bool,
    #[serde(default = "default_true")]
    pub share_privacy_preferences: bool,
    #[serde(default = "default_true")]
    pub share_givebutter_supporters: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateNetworkInput {
    pub name: String,
    pub slug: Option<String>,
    #[serde(default)]
    pub description: String,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
}

fn default_true() -> bool {
    true
}

pub fn normalize_network_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    truncate_chars(&out, 48)
}

fn validate_name_and_slug(
    name_raw: &str,
    slug_raw: Option<&str>,
) -> NetworkResult<(String, String)> {
    let name = truncate_chars(name_raw.trim(), 80);
    if name.len() < 2 {
        return Err(NetworkError::Validation(
            "Network name must be at least 2 characters.".to_string(),
        ));
    }
    let slug_source = slug_raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&name);
    let slug = normalize_network_slug(slug_source);
    if slug.len() < 2 {
        return Err(NetworkError::Validation(
            "Network slug must contain at least 2 letters or numbers.".to_string(),
        ));
    }
    Ok((name, slug))
}

pub async fn list_networks(pool: &PgPool) -> sqlx::Result<Vec<CommunityNetworkRow>> {
    sqlx::query_as(
        r#"
        SELECT
            id, slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, created_at, updated_at
        FROM community_networks
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await
}

pub async fn get_network(pool: &PgPool, id: i64) -> sqlx::Result<Option<CommunityNetworkRow>> {
    sqlx::query_as(
        r#"
        SELECT
            id, slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, created_at, updated_at
        FROM community_networks
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn get_network_by_slug(
    pool: &PgPool,
    slug: &str,
) -> sqlx::Result<Option<CommunityNetworkRow>> {
    let clean = normalize_network_slug(slug);
    sqlx::query_as(
        r#"
        SELECT
            id, slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, created_at, updated_at
        FROM community_networks
        WHERE slug = $1
        "#,
    )
    .bind(clean)
    .fetch_optional(pool)
    .await
}

pub async fn create_network(
    pool: &PgPool,
    input: &CreateNetworkInput,
    created_by: Option<u64>,
) -> NetworkResult<CommunityNetworkRow> {
    let (name, slug) = validate_name_and_slug(&input.name, input.slug.as_deref())?;
    let description = truncate_chars(input.description.trim(), 300);

    let row: CommunityNetworkRow = sqlx::query_as(
        r#"
        INSERT INTO community_networks (
            slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, utc_now_iso())
        RETURNING
            id, slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, created_at, updated_at
        "#,
    )
    .bind(&slug)
    .bind(&name)
    .bind(&description)
    .bind(input.share_tomato_economy)
    .bind(input.share_privacy_preferences)
    .bind(input.share_givebutter_supporters)
    .bind(created_by.map(|u| u as i64))
    .fetch_one(pool)
    .await?;

    Ok(row)
}

pub async fn update_network(
    pool: &PgPool,
    id: i64,
    input: &UpdateNetworkInput,
) -> NetworkResult<CommunityNetworkRow> {
    let existing = get_network(pool, id)
        .await?
        .ok_or_else(|| NetworkError::NotFound("Community Network not found.".to_string()))?;

    let (name, slug) = validate_name_and_slug(
        &input.name,
        input.slug.as_deref().or(Some(existing.slug.as_str())),
    )?;
    let description = truncate_chars(input.description.trim(), 300);

    let row: CommunityNetworkRow = sqlx::query_as(
        r#"
        UPDATE community_networks
        SET slug = $2,
            name = $3,
            description = $4,
            share_tomato_economy = $5,
            share_privacy_preferences = $6,
            share_givebutter_supporters = $7,
            updated_at = utc_now_iso()
        WHERE id = $1
        RETURNING
            id, slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, created_at, updated_at
        "#,
    )
    .bind(id)
    .bind(&slug)
    .bind(&name)
    .bind(&description)
    .bind(input.share_tomato_economy)
    .bind(input.share_privacy_preferences)
    .bind(input.share_givebutter_supporters)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

pub async fn delete_network(pool: &PgPool, id: i64) -> NetworkResult<bool> {
    let res = sqlx::query("DELETE FROM community_networks WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn list_network_guild_ids(pool: &PgPool, network_id: i64) -> sqlx::Result<Vec<u64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT guild_id FROM guilds WHERE network_id = $1 ORDER BY is_primary DESC, guild_id ASC",
    )
    .bind(network_id)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|(id,)| from_db_id(id).map(|nz| nz.get()))
        .collect())
}

/// Resolve the active Tomato Game scope key (`net:<id>` when networked & shared, else `guild:<gid>`).
pub async fn resolve_tomato_scope_key(pool: &PgPool, guild_id: u64) -> sqlx::Result<String> {
    let row: Option<(Option<i64>, Option<bool>)> = sqlx::query_as(
        r#"
        SELECT g.network_id, n.share_tomato_economy
        FROM guilds g
        LEFT JOIN community_networks n ON n.id = g.network_id
        WHERE g.guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    match row {
        Some((Some(net_id), Some(true))) => Ok(network_scope_key(net_id)),
        _ => Ok(guild_scope_key(guild_id)),
    }
}

/// Resolve the active GDPR privacy preferences scope key (`net:<id>` when networked & shared, else `guild:<gid>`).
pub async fn resolve_privacy_scope_key(pool: &PgPool, guild_id: u64) -> sqlx::Result<String> {
    let row: Option<(Option<i64>, Option<bool>)> = sqlx::query_as(
        r#"
        SELECT g.network_id, n.share_privacy_preferences
        FROM guilds g
        LEFT JOIN community_networks n ON n.id = g.network_id
        WHERE g.guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;

    match row {
        Some((Some(net_id), Some(true))) => Ok(network_scope_key(net_id)),
        _ => Ok(guild_scope_key(guild_id)),
    }
}

/// Merge a standalone guild's Tomato economy (`guild:<gid>`) into a target Community Network
/// (`net:<network_id>`), preserving existing rows in both scopes cleanly when an owner chooses
/// to fold an existing server's balances into a network.
pub async fn merge_guild_tomato_into_network(
    pool: &PgPool,
    guild_id: u64,
    network_id: i64,
) -> sqlx::Result<u64> {
    let src = guild_scope_key(guild_id);
    let dst = network_scope_key(network_id);
    let mut tx = pool.begin().await?;

    let stats_res = sqlx::query(
        r#"
        INSERT INTO tomato_stats (
            scope_key, user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit,
            claimed_starter, coins, last_daily_claim, message_count, next_milestone,
            daily_streak, best_daily_streak, lootbox_pity,
            current_hit_streak, best_hit_streak, current_dodge_streak, best_dodge_streak,
            perfect_catches, fastest_dodge_ms, duels_won, duels_lost,
            opted_out, basil_only, basil_given, basil_received, basil_buff_charges,
            caprese_plated, updated_at
        )
        SELECT
            $2, user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit,
            claimed_starter, coins, last_daily_claim, message_count, next_milestone,
            daily_streak, best_daily_streak, lootbox_pity,
            current_hit_streak, best_hit_streak, current_dodge_streak, best_dodge_streak,
            perfect_catches, fastest_dodge_ms, duels_won, duels_lost,
            opted_out, basil_only, basil_given, basil_received, basil_buff_charges,
            caprese_plated, utc_now_iso()
        FROM tomato_stats
        WHERE scope_key = $1
        ON CONFLICT (scope_key, user_id) DO UPDATE SET
            tomatoes_thrown = tomato_stats.tomatoes_thrown + EXCLUDED.tomatoes_thrown,
            tomatoes_landed = tomato_stats.tomatoes_landed + EXCLUDED.tomatoes_landed,
            tomatoes_dodged = tomato_stats.tomatoes_dodged + EXCLUDED.tomatoes_dodged,
            times_hit = tomato_stats.times_hit + EXCLUDED.times_hit,
            claimed_starter = tomato_stats.claimed_starter OR EXCLUDED.claimed_starter,
            coins = LEAST(tomato_stats.coins + EXCLUDED.coins, 10000000),
            message_count = tomato_stats.message_count + EXCLUDED.message_count,
            best_daily_streak = GREATEST(tomato_stats.best_daily_streak, EXCLUDED.best_daily_streak),
            best_hit_streak = GREATEST(tomato_stats.best_hit_streak, EXCLUDED.best_hit_streak),
            best_dodge_streak = GREATEST(tomato_stats.best_dodge_streak, EXCLUDED.best_dodge_streak),
            perfect_catches = tomato_stats.perfect_catches + EXCLUDED.perfect_catches,
            fastest_dodge_ms = CASE
                WHEN tomato_stats.fastest_dodge_ms IS NULL THEN EXCLUDED.fastest_dodge_ms
                WHEN EXCLUDED.fastest_dodge_ms IS NULL THEN tomato_stats.fastest_dodge_ms
                ELSE LEAST(tomato_stats.fastest_dodge_ms, EXCLUDED.fastest_dodge_ms)
            END,
            duels_won = tomato_stats.duels_won + EXCLUDED.duels_won,
            duels_lost = tomato_stats.duels_lost + EXCLUDED.duels_lost,
            basil_given = tomato_stats.basil_given + EXCLUDED.basil_given,
            basil_received = tomato_stats.basil_received + EXCLUDED.basil_received,
            basil_buff_charges = LEAST(tomato_stats.basil_buff_charges + EXCLUDED.basil_buff_charges, 3),
            caprese_plated = tomato_stats.caprese_plated + EXCLUDED.caprese_plated,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(&src)
    .bind(&dst)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO tomato_inventory (scope_key, user_id, item_name, quantity)
        SELECT $2, user_id, item_name, quantity
        FROM tomato_inventory
        WHERE scope_key = $1 AND quantity > 0
        ON CONFLICT (scope_key, user_id, item_name) DO UPDATE SET
            quantity = LEAST(tomato_inventory.quantity + EXCLUDED.quantity, 10000)
        "#,
    )
    .bind(&src)
    .bind(&dst)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM tomato_inventory WHERE scope_key = $1")
        .bind(&src)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM tomato_stats WHERE scope_key = $1")
        .bind(&src)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(stats_res.rows_affected())
}
