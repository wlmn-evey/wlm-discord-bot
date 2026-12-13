use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};

use crate::serde_snowflake::{self, from_db_id, parse_snowflake, truncate_chars};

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
            && db_err.constraint().is_some_and(|c| {
                c == "community_networks_slug_key"
                    || (c.contains("community_networks") && c.contains("slug"))
            })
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
    /// Optional guild ID (within this network) to receive shared `net:<id>` Tomato balances when
    /// disabling `share_tomato_economy`. Defaults to the network's primary guild (or lowest active guild).
    #[serde(default)]
    pub tomato_destination_guild_id: Option<String>,
    /// When enabling `share_tomato_economy` (`false -> true`), atomically merge each attached
    /// guild's standalone Tomato economy into `net:<id>`. Defaults to `true`.
    #[serde(default = "default_true")]
    pub merge_guild_tomato_economies: bool,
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

/// Transactionally move all `processing_restrictions` and `privacy_consents` from `from_scope`
/// into `to_scope`, preserving the strictest union of active opt-outs/consents without hitting
/// partial unique index conflicts or leaving stale active rows behind in `from_scope`.
pub(crate) async fn move_privacy_preferences_between_scopes_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    from_scope: &str,
    to_scope: &str,
) -> sqlx::Result<()> {
    if from_scope == to_scope {
        return Ok(());
    }

    sqlx::query(
        r#"
        UPDATE processing_restrictions
        SET scope_key = $2
        WHERE scope_key = $1
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions existing
              WHERE existing.scope_key = $2
                AND existing.user_id = processing_restrictions.user_id
                AND existing.restriction_type = processing_restrictions.restriction_type
                AND existing.lifted_at IS NULL
                AND processing_restrictions.lifted_at IS NULL
          )
        "#,
    )
    .bind(from_scope)
    .bind(to_scope)
    .execute(&mut **tx)
    .await?;

    // Remove superseded active duplicates remaining in `from_scope` so lifting an opt-out in
    // `to_scope` can never resurrect an old `from_scope` row if scopes later separate.
    sqlx::query("DELETE FROM processing_restrictions WHERE scope_key = $1 AND lifted_at IS NULL")
        .bind(from_scope)
        .execute(&mut **tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE privacy_consents
        SET scope_key = $2
        WHERE scope_key = $1
          AND NOT EXISTS (
              SELECT 1 FROM privacy_consents existing
              WHERE existing.scope_key = $2
                AND existing.user_id = privacy_consents.user_id
                AND existing.consent_type = privacy_consents.consent_type
                AND existing.revoked_at IS NULL
                AND privacy_consents.revoked_at IS NULL
          )
        "#,
    )
    .bind(from_scope)
    .bind(to_scope)
    .execute(&mut **tx)
    .await?;

    sqlx::query("DELETE FROM privacy_consents WHERE scope_key = $1 AND revoked_at IS NULL")
        .bind(from_scope)
        .execute(&mut **tx)
        .await?;

    Ok(())
}

/// Transactionally copy all active `processing_restrictions` and `privacy_consents` from
/// `from_scope` into `to_scope` (`ON CONFLICT DO NOTHING`), leaving `from_scope` intact for peers.
pub(crate) async fn copy_active_privacy_preferences_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    from_scope: &str,
    to_scope: &str,
) -> sqlx::Result<()> {
    if from_scope == to_scope {
        return Ok(());
    }

    sqlx::query(
        r#"
        INSERT INTO processing_restrictions (scope_key, user_id, restriction_type, reason, created_at)
        SELECT $2, user_id, restriction_type, reason, created_at
        FROM processing_restrictions
        WHERE scope_key = $1 AND lifted_at IS NULL
        ON CONFLICT (scope_key, user_id, restriction_type) WHERE lifted_at IS NULL
        DO NOTHING
        "#,
    )
    .bind(from_scope)
    .bind(to_scope)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO privacy_consents (scope_key, user_id, consent_type, source, granted_at)
        SELECT $2, user_id, consent_type, source, granted_at
        FROM privacy_consents
        WHERE scope_key = $1 AND revoked_at IS NULL
        ON CONFLICT (scope_key, user_id, consent_type) WHERE revoked_at IS NULL
        DO NOTHING
        "#,
    )
    .bind(from_scope)
    .bind(to_scope)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

/// Remove active privacy rows from a shared network scope once they have been copied back to every
/// member guild (prevents stale opt-outs from resurrecting if sharing is later re-enabled).
pub(crate) async fn clear_active_privacy_preferences_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    scope_key: &str,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM processing_restrictions WHERE scope_key = $1 AND lifted_at IS NULL")
        .bind(scope_key)
        .execute(&mut **tx)
        .await?;

    sqlx::query("DELETE FROM privacy_consents WHERE scope_key = $1 AND revoked_at IS NULL")
        .bind(scope_key)
        .execute(&mut **tx)
        .await?;

    Ok(())
}

/// Resolve destination guild for moving shared `net:<id>` Tomato balances back to a standalone guild.
fn pick_tomato_destination_guild(
    ordered_network_guilds: &[u64],
    explicit_dest: Option<u64>,
) -> NetworkResult<Option<u64>> {
    if let Some(dest) = explicit_dest {
        if !ordered_network_guilds.contains(&dest) {
            return Err(NetworkError::Validation(
                "tomato_destination_guild_id must be a guild currently attached to this Community Network."
                    .to_string(),
            ));
        }
        return Ok(Some(dest));
    }
    Ok(ordered_network_guilds.first().copied())
}

pub async fn update_network(
    pool: &PgPool,
    id: i64,
    input: &UpdateNetworkInput,
) -> NetworkResult<CommunityNetworkRow> {
    let explicit_dest = match input
        .tomato_destination_guild_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            parse_snowflake(raw)
                .map_err(|msg| {
                    NetworkError::Validation(format!("tomato_destination_guild_id: {msg}"))
                })?
                .get(),
        ),
        None => None,
    };

    let mut tx = pool.begin().await?;
    let existing: CommunityNetworkRow = sqlx::query_as(
        r#"
        SELECT
            id, slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, created_at, updated_at
        FROM community_networks
        WHERE id = $1
        FOR UPDATE
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| NetworkError::NotFound("Community Network not found.".to_string()))?;

    let (name, slug) = validate_name_and_slug(
        &input.name,
        input.slug.as_deref().or(Some(existing.slug.as_str())),
    )?;
    let description = truncate_chars(input.description.trim(), 300);

    let member_rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT guild_id
        FROM guilds
        WHERE network_id = $1
        ORDER BY is_primary DESC, is_active DESC, guild_id ASC
        FOR UPDATE
        "#,
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let network_guilds: Vec<u64> = member_rows
        .into_iter()
        .filter_map(|(gid,)| from_db_id(gid).map(|nz| nz.get()))
        .collect();

    let net_scope = network_scope_key(id);

    // Preserve GDPR opt-outs & consents across `share_privacy_preferences` transitions.
    if !existing.share_privacy_preferences && input.share_privacy_preferences {
        for &gid in &network_guilds {
            move_privacy_preferences_between_scopes_in_tx(
                &mut tx,
                &guild_scope_key(gid),
                &net_scope,
            )
            .await?;
        }
    } else if existing.share_privacy_preferences && !input.share_privacy_preferences {
        for &gid in &network_guilds {
            copy_active_privacy_preferences_in_tx(&mut tx, &net_scope, &guild_scope_key(gid))
                .await?;
        }
        clear_active_privacy_preferences_in_tx(&mut tx, &net_scope).await?;
    }

    // Synchronize Tomato economy across `share_tomato_economy` transitions.
    if existing.share_tomato_economy
        && !input.share_tomato_economy
        && let Some(dest_gid) = pick_tomato_destination_guild(&network_guilds, explicit_dest)?
    {
        merge_tomato_scopes_in_tx(&mut tx, &net_scope, &guild_scope_key(dest_gid)).await?;
    } else if !existing.share_tomato_economy
        && input.share_tomato_economy
        && input.merge_guild_tomato_economies
    {
        for &gid in &network_guilds {
            merge_tomato_scopes_in_tx(&mut tx, &guild_scope_key(gid), &net_scope).await?;
        }
    }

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
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

pub async fn delete_network(pool: &PgPool, id: i64) -> NetworkResult<bool> {
    delete_network_with_tomato_destination(pool, id, None).await
}

/// Delete a Community Network transactionally:
/// - Copies active `net:<id>` privacy opt-outs & consents back to every attached guild before detaching.
/// - Moves shared `net:<id>` Tomato balances & inventories into `tomato_destination_guild_id`
///   (defaulting to the network's primary guild, else the lowest active attached guild).
pub async fn delete_network_with_tomato_destination(
    pool: &PgPool,
    id: i64,
    tomato_destination_guild_id: Option<u64>,
) -> NetworkResult<bool> {
    let mut tx = pool.begin().await?;
    let existing: Option<CommunityNetworkRow> = sqlx::query_as(
        r#"
        SELECT
            id, slug, name, description,
            share_tomato_economy, share_privacy_preferences, share_givebutter_supporters,
            created_by, created_at, updated_at
        FROM community_networks
        WHERE id = $1
        FOR UPDATE
        "#,
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(existing) = existing else {
        tx.commit().await?;
        return Ok(false);
    };

    let member_rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT guild_id
        FROM guilds
        WHERE network_id = $1
        ORDER BY is_primary DESC, is_active DESC, guild_id ASC
        FOR UPDATE
        "#,
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let network_guilds: Vec<u64> = member_rows
        .into_iter()
        .filter_map(|(gid,)| from_db_id(gid).map(|nz| nz.get()))
        .collect();

    let net_scope = network_scope_key(id);

    if existing.share_privacy_preferences {
        for &gid in &network_guilds {
            copy_active_privacy_preferences_in_tx(&mut tx, &net_scope, &guild_scope_key(gid))
                .await?;
        }
        clear_active_privacy_preferences_in_tx(&mut tx, &net_scope).await?;
    }

    if existing.share_tomato_economy
        && let Some(dest_gid) =
            pick_tomato_destination_guild(&network_guilds, tomato_destination_guild_id)?
    {
        merge_tomato_scopes_in_tx(&mut tx, &net_scope, &guild_scope_key(dest_gid)).await?;
    }

    let res = sqlx::query("DELETE FROM community_networks WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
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

/// Resolve the write scope without falling back to a cached/default guild on read failure.
/// Follow set_guild_network's network-before-guild lock order. Hold the shared locks
/// through commit so a split or merge cannot strand the change on a former key.
pub async fn resolve_privacy_scope_key_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
) -> sqlx::Result<String> {
    let gid = guild_id as i64;
    let peek: Option<Option<i64>> =
        sqlx::query_scalar("SELECT network_id FROM guilds WHERE guild_id = $1")
            .bind(gid)
            .fetch_optional(&mut **tx)
            .await?;
    let network_key = if let Some(Some(network_id)) = peek {
        let shared: bool = sqlx::query_scalar(
            "SELECT share_privacy_preferences FROM community_networks WHERE id = $1 FOR SHARE",
        )
        .bind(network_id)
        .fetch_one(&mut **tx)
        .await?;
        shared.then(|| network_scope_key(network_id))
    } else {
        None
    };
    let locked: Option<Option<i64>> =
        sqlx::query_scalar("SELECT network_id FROM guilds WHERE guild_id = $1 FOR SHARE")
            .bind(gid)
            .fetch_optional(&mut **tx)
            .await?;
    if locked != peek {
        return Err(sqlx::Error::Protocol(
            "Guild network changed during privacy update. Please retry.".into(),
        ));
    }
    // As with resolve_privacy_scope_key, legacy standalone guilds may have no registry row.
    Ok(network_key.unwrap_or_else(|| guild_scope_key(guild_id)))
}

/// Resolve the active Tomato Game scope key inside an existing transaction.
pub(crate) async fn resolve_tomato_scope_key_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
) -> sqlx::Result<String> {
    let row: Option<(Option<i64>, Option<bool>)> = sqlx::query_as(
        r#"
        SELECT g.network_id, n.share_tomato_economy
        FROM guilds g
        LEFT JOIN community_networks n ON n.id = g.network_id
        WHERE g.guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(&mut **tx)
    .await?;

    match row {
        Some((Some(net_id), Some(true))) => Ok(network_scope_key(net_id)),
        _ => Ok(guild_scope_key(guild_id)),
    }
}

/// Atomically merge all `tomato_stats` and `tomato_inventory` rows from `src_scope` into
/// `dst_scope` inside an existing transaction, preserving `opted_out`, `basil_only`,
/// `last_daily_claim`, `daily_streak`, `lootbox_pity`, and `next_milestone`, then removing `src_scope`.
pub(crate) async fn merge_tomato_scopes_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    src_scope: &str,
    dst_scope: &str,
) -> sqlx::Result<u64> {
    if src_scope == dst_scope {
        return Ok(0);
    }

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
            last_daily_claim = CASE
                WHEN tomato_stats.last_daily_claim IS NULL THEN EXCLUDED.last_daily_claim
                WHEN EXCLUDED.last_daily_claim IS NULL THEN tomato_stats.last_daily_claim
                ELSE GREATEST(tomato_stats.last_daily_claim, EXCLUDED.last_daily_claim)
            END,
            message_count = tomato_stats.message_count + EXCLUDED.message_count,
            next_milestone = GREATEST(tomato_stats.next_milestone, EXCLUDED.next_milestone),
            daily_streak = GREATEST(tomato_stats.daily_streak, EXCLUDED.daily_streak),
            best_daily_streak = GREATEST(tomato_stats.best_daily_streak, EXCLUDED.best_daily_streak),
            lootbox_pity = GREATEST(tomato_stats.lootbox_pity, EXCLUDED.lootbox_pity),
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
            opted_out = tomato_stats.opted_out OR EXCLUDED.opted_out,
            basil_only = CASE
                WHEN (tomato_stats.opted_out OR EXCLUDED.opted_out) THEN FALSE
                ELSE (tomato_stats.basil_only OR EXCLUDED.basil_only)
            END,
            basil_given = tomato_stats.basil_given + EXCLUDED.basil_given,
            basil_received = tomato_stats.basil_received + EXCLUDED.basil_received,
            basil_buff_charges = LEAST(tomato_stats.basil_buff_charges + EXCLUDED.basil_buff_charges, 3),
            caprese_plated = tomato_stats.caprese_plated + EXCLUDED.caprese_plated,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(src_scope)
    .bind(dst_scope)
    .execute(&mut **tx)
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
    .bind(src_scope)
    .bind(dst_scope)
    .execute(&mut **tx)
    .await?;

    sqlx::query("DELETE FROM tomato_inventory WHERE scope_key = $1")
        .bind(src_scope)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM tomato_stats WHERE scope_key = $1")
        .bind(src_scope)
        .execute(&mut **tx)
        .await?;

    Ok(stats_res.rows_affected())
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
    let merged = merge_tomato_scopes_in_tx(&mut tx, &src, &dst).await?;
    tx.commit().await?;
    Ok(merged)
}

/// Move a Community Network's shared Tomato economy (`net:<network_id>`) into a standalone guild
/// (`guild:<dest_guild_id>`), preserving `opted_out`, `basil_only`, `last_daily_claim`, and `lootbox_pity`.
pub async fn move_network_tomato_to_guild(
    pool: &PgPool,
    network_id: i64,
    dest_guild_id: u64,
) -> sqlx::Result<u64> {
    let src = network_scope_key(network_id);
    let dst = guild_scope_key(dest_guild_id);
    let mut tx = pool.begin().await?;
    let moved = merge_tomato_scopes_in_tx(&mut tx, &src, &dst).await?;
    tx.commit().await?;
    Ok(moved)
}
