use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use serde::{Serialize, Serializer};
use sqlx::PgPool;

use crate::serde_snowflake;

fn serialize_u64_snowflake<S>(val: &u64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&val.to_string())
}

fn serialize_vec_u64_snowflakes<S>(vals: &[u64], serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    use serde::ser::SerializeSeq;
    let mut seq = serializer.serialize_seq(Some(vals.len()))?;
    for v in vals {
        seq.serialize_element(&v.to_string())?;
    }
    seq.end()
}

use super::{
    ACTIVITY_RECHARGE_MINUTES, ACTIVITY_RECHARGE_UNIQUE_USERS, ACTIVITY_TARGET_WINDOW_SECONDS,
    ACTIVITY_WINDOW_SECONDS, GooseChaosLevel, GooseError, GooseRandomActionType, GooseResult,
    GooseSettingsRow, GooseSpawnSource, NEW_MEMBER_BONUS_MINUTES, compute_action_interval_minutes,
    compute_chaos_level, compute_feed_extension, format_utc_iso, parse_utc_iso,
};

const RAMPAGE_SELECT_COLS: &str = "\
    id, guild_id, goose_name, chaos_level, harvester_id, spawn_source, \
    total_feedings, total_actions, nemesis_id, champion_id, \
    channel_id, watch_thread_id, started_at, expires_at, last_action_at, \
    next_action_at, ended_at, end_reason, end_failure_count, \
    gazette_channel_id, gazette_message_id, created_at, updated_at";

const ACTION_SELECT_COLS: &str = "\
    id, rampage_id, guild_id, action_type, actor_id, target_id, \
    channel_id, detail_json, created_at";

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GooseRampageRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub goose_name: String,
    pub chaos_level: String,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub harvester_id: i64,
    pub spawn_source: String,
    pub total_feedings: i64,
    pub total_actions: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub nemesis_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub champion_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub watch_thread_id: Option<i64>,
    pub started_at: String,
    pub expires_at: String,
    pub last_action_at: Option<String>,
    pub next_action_at: String,
    pub ended_at: Option<String>,
    pub end_reason: Option<String>,
    pub end_failure_count: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub gazette_channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub gazette_message_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

impl GooseRampageRow {
    pub fn parsed_chaos_level(&self) -> GooseChaosLevel {
        GooseChaosLevel::from_db_str(&self.chaos_level)
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        parse_utc_iso(&self.expires_at).is_some_and(|exp| now >= exp)
    }

    pub fn is_action_due(&self, now: DateTime<Utc>) -> bool {
        parse_utc_iso(&self.next_action_at).is_some_and(|next| now >= next)
    }

    pub fn remaining_seconds(&self, now: DateTime<Utc>) -> i64 {
        parse_utc_iso(&self.expires_at)
            .map(|exp| exp.signed_duration_since(now).num_seconds().max(0))
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GooseActionRow {
    pub id: i64,
    pub rampage_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub action_type: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub actor_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub target_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
    pub detail_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GooseRampageWebhook {
    pub rampage_id: i64,
    pub webhook_id: i64,
    pub webhook_token: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GooseFeedOutcome {
    pub rampage_id: i64,
    pub goose_name: String,
    pub total_feedings: i64,
    pub previous_chaos_level: GooseChaosLevel,
    pub chaos_level: GooseChaosLevel,
    pub escalated: bool,
    pub extension_minutes: i64,
    pub actual_added_minutes: i64,
    pub capped_at_max: bool,
    pub new_expires_at: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub watch_thread_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GooseActivityRechargeOutcome {
    pub recharged: bool,
    pub rampage_id: Option<i64>,
    pub goose_name: Option<String>,
    pub added_minutes: i64,
    pub new_expires_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub watch_thread_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GooseNewMemberBonusOutcome {
    pub rampage_id: i64,
    pub goose_name: String,
    pub added_minutes: i64,
    pub new_expires_at: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub watch_thread_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GooseAwardHolder {
    #[serde(serialize_with = "serialize_u64_snowflake")]
    pub member_id: u64,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GooseGazetteData {
    pub rampage: GooseRampageRow,
    pub total_splatted: i64,
    pub total_gifts_dropped: i64,
    pub total_blessings_given: i64,
    pub total_honks: i64,
    pub nemesis: Option<GooseAwardHolder>,
    pub champion: Option<GooseAwardHolder>,
    #[serde(serialize_with = "serialize_vec_u64_snowflakes")]
    pub goose_crew_member_ids: Vec<u64>,
    pub peak_chaos_level: GooseChaosLevel,
    pub duration_minutes: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GoosePlayerStats {
    pub member_id: String,
    pub guild_id: String,
    pub total_times_splatted: i64,
    pub total_gifts_received: i64,
    pub total_blessings_received: i64,
    pub total_feedings: i64,
    pub times_as_nemesis: i64,
    pub times_as_champion: i64,
    pub rampages_witnessed: i64,
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db_err| db_err.code())
        .is_some_and(|code| code == "23505")
}

pub async fn get_active_rampage(
    pool: &PgPool,
    guild_id: u64,
) -> GooseResult<Option<GooseRampageRow>> {
    let sql = format!(
        "SELECT {RAMPAGE_SELECT_COLS} FROM goose_rampages WHERE guild_id = $1 AND ended_at IS NULL LIMIT 1"
    );
    let row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(guild_id as i64)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

pub async fn get_rampage(
    pool: &PgPool,
    guild_id: u64,
    rampage_id: i64,
) -> GooseResult<Option<GooseRampageRow>> {
    let sql =
        format!("SELECT {RAMPAGE_SELECT_COLS} FROM goose_rampages WHERE id = $1 AND guild_id = $2");
    let row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(rampage_id)
        .bind(guild_id as i64)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

/// Atomically create a new active rampage for `guild_id`.
/// The partial unique index `uq_goose_rampages_one_active_per_guild` ensures concurrent spawn
/// attempts cannot produce two active rampages.
#[allow(clippy::too_many_arguments)]
pub async fn create_rampage(
    pool: &PgPool,
    guild_id: u64,
    goose_name: &str,
    harvester_id: u64,
    spawn_source: GooseSpawnSource,
    channel_id: Option<u64>,
    settings: &GooseSettingsRow,
    now: DateTime<Utc>,
    interval_unit_roll: f64,
) -> GooseResult<GooseRampageRow> {
    let started_iso = format_utc_iso(now);
    let expires_dt = now + Duration::minutes(settings.base_duration_minutes);
    let expires_iso = format_utc_iso(expires_dt);
    let first_interval = compute_action_interval_minutes(
        GooseChaosLevel::Normal,
        settings.action_interval_min_minutes,
        settings.action_interval_max_minutes,
        interval_unit_roll,
    );
    let next_action_iso = format_utc_iso(now + Duration::minutes(first_interval));

    let sql = format!(
        r#"
        INSERT INTO goose_rampages (
            guild_id, goose_name, chaos_level, harvester_id, spawn_source,
            channel_id, started_at, expires_at, last_action_at, next_action_at,
            created_at, updated_at
        )
        VALUES ($1, $2, 'normal', $3, $4, $5, $6, $7, $6, $8, $6, $6)
        RETURNING {RAMPAGE_SELECT_COLS}
        "#
    );

    let res = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(guild_id as i64)
        .bind(goose_name)
        .bind(harvester_id as i64)
        .bind(spawn_source.as_str())
        .bind(channel_id.map(|c| c as i64))
        .bind(&started_iso)
        .bind(&expires_iso)
        .bind(&next_action_iso)
        .fetch_one(pool)
        .await;

    match res {
        Ok(row) => Ok(row),
        Err(err) if is_unique_violation(&err) => Err(GooseError::AlreadyActive(
            "A goose rampage is already active in this server.".to_string(),
        )),
        Err(err) => Err(err.into()),
    }
}

/// Attach broadcast channel, watch thread, and optional temporary webhook to an active rampage.
/// Returns `Ok(true)` if the rampage was still active and updated, or `Ok(false)` if it already ended
/// (preventing orphaned webhook records from attaching to a finalized rampage).
pub async fn attach_broadcast_targets(
    pool: &PgPool,
    rampage_id: i64,
    channel_id: u64,
    watch_thread_id: Option<u64>,
    webhook: Option<(u64, String)>,
) -> GooseResult<bool> {
    let mut tx = pool.begin().await?;

    let updated = sqlx::query(
        r#"
        UPDATE goose_rampages
        SET channel_id = $2,
            watch_thread_id = $3,
            updated_at = utc_now_iso()
        WHERE id = $1 AND ended_at IS NULL
        "#,
    )
    .bind(rampage_id)
    .bind(channel_id as i64)
    .bind(watch_thread_id.map(|id| id as i64))
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    if let Some((webhook_id, webhook_token)) = webhook {
        sqlx::query(
            r#"
            INSERT INTO goose_rampage_webhooks (rampage_id, webhook_id, webhook_token, created_at)
            VALUES ($1, $2, $3, utc_now_iso())
            ON CONFLICT (rampage_id) DO UPDATE SET
                webhook_id = EXCLUDED.webhook_id,
                webhook_token = EXCLUDED.webhook_token
            "#,
        )
        .bind(rampage_id)
        .bind(webhook_id as i64)
        .bind(webhook_token)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(true)
}

pub async fn get_rampage_webhook(
    pool: &PgPool,
    rampage_id: i64,
) -> GooseResult<Option<GooseRampageWebhook>> {
    let row = sqlx::query_as(
        r#"
        SELECT w.rampage_id, w.webhook_id, w.webhook_token
        FROM goose_rampage_webhooks w
        INNER JOIN goose_rampages r ON r.id = w.rampage_id
        WHERE w.rampage_id = $1
          AND r.ended_at IS NULL
        "#,
    )
    .bind(rampage_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// List temporary Goose webhooks whose parent rampage has already ended (`ended_at IS NOT NULL`)
/// but whose Discord deletion has not yet been confirmed (for example when Discord was offline or
/// webhook deletion transiently failed).
pub async fn list_orphaned_ended_rampage_webhooks(
    pool: &PgPool,
) -> GooseResult<Vec<GooseRampageWebhook>> {
    let rows = sqlx::query_as(
        r#"
        SELECT w.rampage_id, w.webhook_id, w.webhook_token
        FROM goose_rampage_webhooks w
        INNER JOIN goose_rampages r ON r.id = w.rampage_id
        WHERE r.ended_at IS NOT NULL
        ORDER BY w.rampage_id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn delete_rampage_webhook(pool: &PgPool, rampage_id: i64) -> GooseResult<()> {
    sqlx::query("DELETE FROM goose_rampage_webhooks WHERE rampage_id = $1")
        .bind(rampage_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Fast read-only check returning `Some(ready_unix)` if `feeder_id` is still on feed cooldown for
/// `rampage_id` (used before publicly deferring `/goose feed` so cooldown rejections stay ephemeral;
/// `feed_goose` still enforces the cooldown atomically under a `FOR UPDATE` row lock).
pub async fn get_user_feed_cooldown_ready_unix(
    pool: &PgPool,
    rampage_id: i64,
    feeder_id: u64,
    feed_cooldown_seconds: i64,
    now: DateTime<Utc>,
) -> GooseResult<Option<i64>> {
    let last_feed: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT created_at
        FROM goose_actions
        WHERE rampage_id = $1 AND action_type = 'feed' AND actor_id = $2
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(rampage_id)
    .bind(feeder_id as i64)
    .fetch_optional(pool)
    .await?;

    if let Some((last_iso,)) = last_feed
        && let Some(last_dt) = parse_utc_iso(&last_iso)
    {
        let elapsed = now.signed_duration_since(last_dt).num_seconds();
        if elapsed < feed_cooldown_seconds {
            let remaining = (feed_cooldown_seconds - elapsed).max(1);
            return Ok(Some((now + Duration::seconds(remaining)).timestamp()));
        }
    }

    Ok(None)
}

/// Atomically feed the active goose: verifies cooldown, increments feed count, escalates chaos,
/// extends `expires_at` with diminishing returns (capped at `max_duration_minutes`), and logs the
/// `feed` action in a single row-locked PostgreSQL transaction.
pub async fn feed_goose(
    pool: &PgPool,
    guild_id: u64,
    feeder_id: u64,
    channel_id: Option<u64>,
    settings: &GooseSettingsRow,
    now: DateTime<Utc>,
) -> GooseResult<GooseFeedOutcome> {
    feed_goose_inner(pool, guild_id, None, feeder_id, channel_id, settings, now).await
}

/// Same as `feed_goose`, additionally verifying atomically under `FOR UPDATE` that the active
/// rampage matches `expected_rampage_id` (guards Spawn Alert / Status card buttons against races
/// with rampage turnover).
pub async fn feed_goose_for_rampage(
    pool: &PgPool,
    guild_id: u64,
    expected_rampage_id: i64,
    feeder_id: u64,
    channel_id: Option<u64>,
    settings: &GooseSettingsRow,
    now: DateTime<Utc>,
) -> GooseResult<GooseFeedOutcome> {
    feed_goose_inner(
        pool,
        guild_id,
        Some(expected_rampage_id),
        feeder_id,
        channel_id,
        settings,
        now,
    )
    .await
}

async fn feed_goose_inner(
    pool: &PgPool,
    guild_id: u64,
    expected_rampage_id: Option<i64>,
    feeder_id: u64,
    channel_id: Option<u64>,
    settings: &GooseSettingsRow,
    now: DateTime<Utc>,
) -> GooseResult<GooseFeedOutcome> {
    if !settings.enabled {
        return Err(GooseError::Disabled(
            "Goose Chaos Events are currently disabled in this server.".to_string(),
        ));
    }

    let mut tx = pool.begin().await?;
    let lock_sql = format!(
        "SELECT {RAMPAGE_SELECT_COLS} FROM goose_rampages WHERE guild_id = $1 AND ended_at IS NULL FOR UPDATE"
    );
    let Some(rampage): Option<GooseRampageRow> = sqlx::query_as(sqlx::AssertSqlSafe(lock_sql))
        .bind(guild_id as i64)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Err(GooseError::NotFound(
            "No goose is currently rampaging in this server.".to_string(),
        ));
    };

    if let Some(expected) = expected_rampage_id
        && rampage.id != expected
    {
        return Err(GooseError::NotFound(
            "That goose has already departed! Run `/goose status` to see the current visitor."
                .to_string(),
        ));
    }

    if rampage.is_expired(now) {
        return Err(GooseError::NotFound(
            "The goose is already wrapping up its rampage!".to_string(),
        ));
    }

    // Per-user feed cooldown check against the latest feed action in this rampage.
    let last_feed: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT created_at
        FROM goose_actions
        WHERE rampage_id = $1 AND action_type = 'feed' AND actor_id = $2
        ORDER BY created_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(rampage.id)
    .bind(feeder_id as i64)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some((last_iso,)) = last_feed
        && let Some(last_dt) = parse_utc_iso(&last_iso)
    {
        let elapsed = now.signed_duration_since(last_dt).num_seconds();
        if elapsed < settings.feed_cooldown_seconds {
            let remaining = (settings.feed_cooldown_seconds - elapsed).max(1);
            let ready_unix = (now + Duration::seconds(remaining)).timestamp();
            return Err(GooseError::Cooldown {
                retry_after_secs: remaining,
                ready_unix,
            });
        }
    }

    let prev_chaos = rampage.parsed_chaos_level();
    let new_total_feedings = rampage.total_feedings + 1;
    let new_chaos = compute_chaos_level(new_total_feedings);
    let extension_minutes = compute_feed_extension(new_total_feedings);

    let started_dt = parse_utc_iso(&rampage.started_at).unwrap_or(now);
    let current_exp = parse_utc_iso(&rampage.expires_at).unwrap_or(now);
    let max_exp = started_dt + Duration::minutes(settings.max_duration_minutes);
    let raw_next_exp = current_exp + Duration::minutes(extension_minutes);
    let capped_at_max = raw_next_exp > max_exp;
    let new_exp = raw_next_exp.min(max_exp).max(current_exp);
    let actual_added_minutes = new_exp
        .signed_duration_since(current_exp)
        .num_minutes()
        .max(0);
    let new_expires_iso = format_utc_iso(new_exp);
    let now_iso = format_utc_iso(now);

    sqlx::query(
        r#"
        UPDATE goose_rampages
        SET total_feedings = $2,
            chaos_level = $3,
            expires_at = $4,
            updated_at = $5
        WHERE id = $1
        "#,
    )
    .bind(rampage.id)
    .bind(new_total_feedings)
    .bind(new_chaos.as_str())
    .bind(&new_expires_iso)
    .bind(&now_iso)
    .execute(&mut *tx)
    .await?;

    let detail = serde_json::json!({
        "extension_minutes": extension_minutes,
        "actual_added_minutes": actual_added_minutes,
        "chaos_level": new_chaos.as_str(),
        "escalated": new_chaos != prev_chaos,
        "total_feedings": new_total_feedings,
    })
    .to_string();

    sqlx::query(
        r#"
        INSERT INTO goose_actions (
            rampage_id, guild_id, action_type, actor_id, target_id, channel_id, detail_json, created_at
        )
        VALUES ($1, $2, 'feed', $3, NULL, $4, $5, $6)
        "#,
    )
    .bind(rampage.id)
    .bind(guild_id as i64)
    .bind(feeder_id as i64)
    .bind(channel_id.map(|c| c as i64))
    .bind(detail)
    .bind(&now_iso)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(GooseFeedOutcome {
        rampage_id: rampage.id,
        goose_name: rampage.goose_name,
        total_feedings: new_total_feedings,
        previous_chaos_level: prev_chaos,
        chaos_level: new_chaos,
        escalated: new_chaos != prev_chaos,
        extension_minutes,
        actual_added_minutes,
        capped_at_max,
        new_expires_at: new_expires_iso,
        watch_thread_id: rampage.watch_thread_id,
        channel_id: rampage.channel_id,
    })
}

/// Record a random goose rampage action (`splat`/`gift`/`blessing`/`honk`), increment `total_actions`,
/// and schedule `next_action_at` atomically.
#[allow(clippy::too_many_arguments)]
pub async fn record_random_action(
    pool: &PgPool,
    guild_id: u64,
    rampage_id: i64,
    action_type: GooseRandomActionType,
    target_id: Option<u64>,
    channel_id: Option<u64>,
    detail: serde_json::Value,
    settings: &GooseSettingsRow,
    now: DateTime<Utc>,
    interval_unit_roll: f64,
) -> GooseResult<(GooseActionRow, GooseRampageRow)> {
    let mut tx = pool.begin().await?;
    let lock_sql = format!(
        "SELECT {RAMPAGE_SELECT_COLS} FROM goose_rampages WHERE id = $1 AND guild_id = $2 AND ended_at IS NULL FOR UPDATE"
    );
    let Some(rampage): Option<GooseRampageRow> = sqlx::query_as(sqlx::AssertSqlSafe(lock_sql))
        .bind(rampage_id)
        .bind(guild_id as i64)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Err(GooseError::NotFound(
            "No active goose rampage found.".to_string(),
        ));
    };

    let now_iso = format_utc_iso(now);
    let chaos = rampage.parsed_chaos_level();
    let next_interval = compute_action_interval_minutes(
        chaos,
        settings.action_interval_min_minutes,
        settings.action_interval_max_minutes,
        interval_unit_roll,
    );
    let next_action_iso = format_utc_iso(now + Duration::minutes(next_interval));

    let action_sql = format!(
        r#"
        INSERT INTO goose_actions (
            rampage_id, guild_id, action_type, actor_id, target_id, channel_id, detail_json, created_at
        )
        VALUES ($1, $2, $3, NULL, $4, $5, $6, $7)
        RETURNING {ACTION_SELECT_COLS}
        "#
    );
    let action: GooseActionRow = sqlx::query_as(sqlx::AssertSqlSafe(action_sql))
        .bind(rampage_id)
        .bind(guild_id as i64)
        .bind(action_type.as_str())
        .bind(target_id.map(|u| u as i64))
        .bind(channel_id.map(|c| c as i64))
        .bind(detail.to_string())
        .bind(&now_iso)
        .fetch_one(&mut *tx)
        .await?;

    let upd_sql = format!(
        r#"
        UPDATE goose_rampages
        SET total_actions = total_actions + 1,
            last_action_at = $2,
            next_action_at = $3,
            updated_at = $2
        WHERE id = $1
        RETURNING {RAMPAGE_SELECT_COLS}
        "#
    );
    let updated: GooseRampageRow = sqlx::query_as(sqlx::AssertSqlSafe(upd_sql))
        .bind(rampage_id)
        .bind(&now_iso)
        .bind(&next_action_iso)
        .fetch_one(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok((action, updated))
}

/// Update `detail_json` on an already-recorded Goose action once its mechanical effect settles.
pub async fn update_action_detail(
    pool: &PgPool,
    action_id: i64,
    detail: serde_json::Value,
) -> GooseResult<()> {
    sqlx::query("UPDATE goose_actions SET detail_json = $2 WHERE id = $1")
        .bind(action_id)
        .bind(detail.to_string())
        .execute(pool)
        .await?;
    Ok(())
}

/// Record a human chatter in `goose_activity` while a rampage is active and check whether 5+
/// unique chatters in the last 15 minutes trigger a `+10 min` activity recharge.
pub async fn record_activity_and_check_recharge(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    settings: &GooseSettingsRow,
    now: DateTime<Utc>,
) -> GooseResult<GooseActivityRechargeOutcome> {
    let Some(active) = get_active_rampage(pool, guild_id).await? else {
        return Ok(GooseActivityRechargeOutcome {
            recharged: false,
            rampage_id: None,
            goose_name: None,
            added_minutes: 0,
            new_expires_at: None,
            watch_thread_id: None,
            channel_id: None,
        });
    };
    if active.is_expired(now) {
        return Ok(GooseActivityRechargeOutcome {
            recharged: false,
            rampage_id: Some(active.id),
            goose_name: Some(active.goose_name),
            added_minutes: 0,
            new_expires_at: None,
            watch_thread_id: active.watch_thread_id,
            channel_id: active.channel_id,
        });
    }

    let now_iso = format_utc_iso(now);
    let window_cutoff_dt = now - Duration::seconds(ACTIVITY_WINDOW_SECONDS);
    let window_cutoff = format_utc_iso(window_cutoff_dt);
    sqlx::query(
        r#"
        INSERT INTO goose_activity (
            guild_id, user_id, last_active_at, counted_for_recharge, recharge_window_started_at
        )
        VALUES ($1, $2, $3, FALSE, $4)
        ON CONFLICT (guild_id, user_id) DO UPDATE SET
            last_active_at = EXCLUDED.last_active_at,
            counted_for_recharge = CASE
                WHEN goose_activity.recharge_window_started_at IS NULL
                    OR goose_activity.recharge_window_started_at <= $5 THEN FALSE
                ELSE goose_activity.counted_for_recharge
            END,
            recharge_window_started_at = CASE
                WHEN goose_activity.recharge_window_started_at IS NULL
                    OR goose_activity.recharge_window_started_at <= $5 THEN EXCLUDED.recharge_window_started_at
                ELSE goose_activity.recharge_window_started_at
            END
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(&now_iso)
    .bind(now)
    .bind(window_cutoff_dt)
    .execute(pool)
    .await?;

    let (uncounted,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM goose_activity
        WHERE guild_id = $1 AND NOT counted_for_recharge AND last_active_at >= $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&window_cutoff)
    .fetch_one(pool)
    .await?;

    if uncounted < ACTIVITY_RECHARGE_UNIQUE_USERS {
        return Ok(GooseActivityRechargeOutcome {
            recharged: false,
            rampage_id: Some(active.id),
            goose_name: Some(active.goose_name),
            added_minutes: 0,
            new_expires_at: None,
            watch_thread_id: active.watch_thread_id,
            channel_id: active.channel_id,
        });
    }

    let mut tx = pool.begin().await?;
    let lock_sql = format!(
        "SELECT {RAMPAGE_SELECT_COLS} FROM goose_rampages WHERE guild_id = $1 AND ended_at IS NULL FOR UPDATE"
    );
    let Some(rampage): Option<GooseRampageRow> = sqlx::query_as(sqlx::AssertSqlSafe(lock_sql))
        .bind(guild_id as i64)
        .fetch_optional(&mut *tx)
        .await?
    else {
        tx.commit().await?;
        return Ok(GooseActivityRechargeOutcome {
            recharged: false,
            rampage_id: None,
            goose_name: None,
            added_minutes: 0,
            new_expires_at: None,
            watch_thread_id: None,
            channel_id: None,
        });
    };

    if rampage.is_expired(now) {
        tx.commit().await?;
        return Ok(GooseActivityRechargeOutcome {
            recharged: false,
            rampage_id: Some(rampage.id),
            goose_name: Some(rampage.goose_name),
            added_minutes: 0,
            new_expires_at: None,
            watch_thread_id: rampage.watch_thread_id,
            channel_id: rampage.channel_id,
        });
    }

    // Re-check count under row lock so two concurrent messages never fire double recharges.
    let (locked_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM goose_activity
        WHERE guild_id = $1 AND NOT counted_for_recharge AND last_active_at >= $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&window_cutoff)
    .fetch_one(&mut *tx)
    .await?;

    if locked_count < ACTIVITY_RECHARGE_UNIQUE_USERS {
        tx.commit().await?;
        return Ok(GooseActivityRechargeOutcome {
            recharged: false,
            rampage_id: Some(rampage.id),
            goose_name: Some(rampage.goose_name),
            added_minutes: 0,
            new_expires_at: None,
            watch_thread_id: rampage.watch_thread_id,
            channel_id: rampage.channel_id,
        });
    }

    sqlx::query(
        r#"
        UPDATE goose_activity
        SET counted_for_recharge = TRUE,
            recharge_window_started_at = $2
        WHERE guild_id = $1 AND NOT counted_for_recharge AND last_active_at >= $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(now)
    .bind(&window_cutoff)
    .execute(&mut *tx)
    .await?;

    let started_dt = parse_utc_iso(&rampage.started_at).unwrap_or(now);
    let current_exp = parse_utc_iso(&rampage.expires_at).unwrap_or(now);
    let max_exp = started_dt + Duration::minutes(settings.max_duration_minutes);
    let new_exp = (current_exp + Duration::minutes(ACTIVITY_RECHARGE_MINUTES))
        .min(max_exp)
        .max(current_exp);
    let added_minutes = new_exp
        .signed_duration_since(current_exp)
        .num_minutes()
        .max(0);
    let new_expires_iso = format_utc_iso(new_exp);

    if added_minutes > 0 {
        sqlx::query("UPDATE goose_rampages SET expires_at = $2, updated_at = $3 WHERE id = $1")
            .bind(rampage.id)
            .bind(&new_expires_iso)
            .bind(&now_iso)
            .execute(&mut *tx)
            .await?;

        let detail = serde_json::json!({
            "unique_chatters": locked_count,
            "added_minutes": added_minutes,
        })
        .to_string();
        sqlx::query(
            r#"
            INSERT INTO goose_actions (
                rampage_id, guild_id, action_type, actor_id, target_id, channel_id, detail_json, created_at
            )
            VALUES ($1, $2, 'activity_recharge', NULL, NULL, $3, $4, $5)
            "#,
        )
        .bind(rampage.id)
        .bind(guild_id as i64)
        .bind(rampage.channel_id)
        .bind(detail)
        .bind(&now_iso)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    Ok(GooseActivityRechargeOutcome {
        recharged: added_minutes > 0,
        rampage_id: Some(rampage.id),
        goose_name: Some(rampage.goose_name),
        added_minutes,
        new_expires_at: Some(new_expires_iso),
        watch_thread_id: rampage.watch_thread_id,
        channel_id: rampage.channel_id,
    })
}

/// Remove a departed or banned member from `goose_activity` so random Goose actions never target
/// someone who has left the server.
pub async fn clear_user_activity(pool: &PgPool, guild_id: u64, user_id: u64) -> GooseResult<u64> {
    let res = sqlx::query("DELETE FROM goose_activity WHERE guild_id = $1 AND user_id = $2")
        .bind(guild_id as i64)
        .bind(user_id as i64)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Return recent active member IDs (last 30 minutes) plus feeders of the current rampage so random
/// goose actions always include active participants (even when recent chatters are Basil-Only or
/// opted out of Tomato games).
pub async fn list_recent_activity_candidates(
    pool: &PgPool,
    guild_id: u64,
    rampage_id: i64,
    now: DateTime<Utc>,
) -> GooseResult<Vec<u64>> {
    let cutoff = format_utc_iso(now - Duration::seconds(ACTIVITY_TARGET_WINDOW_SECONDS));
    let active_rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT user_id
        FROM goose_activity
        WHERE guild_id = $1 AND last_active_at >= $2
        ORDER BY last_active_at DESC
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(&cutoff)
    .fetch_all(pool)
    .await?;

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (uid,) in active_rows {
        if uid > 0 && seen.insert(uid as u64) {
            out.push(uid as u64);
        }
    }

    let feeder_rows: Vec<(Option<i64>,)> = sqlx::query_as(
        r#"
        SELECT DISTINCT actor_id
        FROM goose_actions
        WHERE rampage_id = $1 AND action_type = 'feed' AND actor_id IS NOT NULL AND actor_id > 0
        LIMIT 50
        "#,
    )
    .bind(rampage_id)
    .fetch_all(pool)
    .await?;
    for (maybe_uid,) in feeder_rows {
        if let Some(uid) = maybe_uid
            && uid > 0
            && seen.insert(uid as u64)
        {
            out.push(uid as u64);
        }
    }

    Ok(out)
}

/// Extend an active rampage by `+30 minutes` (capped at `max_duration_minutes`) when a new human
/// member joins the server during an active rampage.
pub async fn apply_new_member_bonus(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    settings: &GooseSettingsRow,
    now: DateTime<Utc>,
) -> GooseResult<Option<GooseNewMemberBonusOutcome>> {
    if !settings.enabled || !settings.new_member_bonus_enabled {
        return Ok(None);
    }

    let mut tx = pool.begin().await?;
    let lock_sql = format!(
        "SELECT {RAMPAGE_SELECT_COLS} FROM goose_rampages WHERE guild_id = $1 AND ended_at IS NULL FOR UPDATE"
    );
    let Some(rampage): Option<GooseRampageRow> = sqlx::query_as(sqlx::AssertSqlSafe(lock_sql))
        .bind(guild_id as i64)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(None);
    };

    if rampage.is_expired(now) {
        return Ok(None);
    }

    // Deduplicate per (rampage_id, member_id) under the rampage row lock so leave/rejoin
    // cycling cannot extend the same rampage repeatedly.
    let already_awarded: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM goose_actions
        WHERE rampage_id = $1 AND action_type = 'new_member_bonus' AND actor_id = $2
        LIMIT 1
        "#,
    )
    .bind(rampage.id)
    .bind(member_id as i64)
    .fetch_optional(&mut *tx)
    .await?;
    if already_awarded.is_some() {
        return Ok(None);
    }

    let started_dt = parse_utc_iso(&rampage.started_at).unwrap_or(now);
    let current_exp = parse_utc_iso(&rampage.expires_at).unwrap_or(now);
    let max_exp = started_dt + Duration::minutes(settings.max_duration_minutes);
    let new_exp = (current_exp + Duration::minutes(NEW_MEMBER_BONUS_MINUTES))
        .min(max_exp)
        .max(current_exp);
    let added_minutes = new_exp
        .signed_duration_since(current_exp)
        .num_minutes()
        .max(0);
    if added_minutes <= 0 {
        return Ok(None);
    }

    let new_expires_iso = format_utc_iso(new_exp);
    let now_iso = format_utc_iso(now);

    let detail = serde_json::json!({
        "added_minutes": added_minutes,
    })
    .to_string();
    let inserted = sqlx::query(
        r#"
        INSERT INTO goose_actions (
            rampage_id, guild_id, action_type, actor_id, target_id, channel_id, detail_json, created_at
        )
        VALUES ($1, $2, 'new_member_bonus', $3, NULL, $4, $5, $6)
        "#,
    )
    .bind(rampage.id)
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(rampage.channel_id)
    .bind(detail)
    .bind(&now_iso)
    .execute(&mut *tx)
    .await;

    match inserted {
        Ok(_) => {}
        Err(err) if is_unique_violation(&err) => return Ok(None),
        Err(err) => return Err(err.into()),
    }

    sqlx::query("UPDATE goose_rampages SET expires_at = $2, updated_at = $3 WHERE id = $1")
        .bind(rampage.id)
        .bind(&new_expires_iso)
        .bind(&now_iso)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(Some(GooseNewMemberBonusOutcome {
        rampage_id: rampage.id,
        goose_name: rampage.goose_name,
        added_minutes,
        new_expires_at: new_expires_iso,
        watch_thread_id: rampage.watch_thread_id,
        channel_id: rampage.channel_id,
    }))
}

/// Atomically end the active rampage for `guild_id`, compute Gazette statistics (Nemesis,
/// Champion Feeder, Goose Crew), clear transient webhook & activity tables, and return the
/// finalized `GooseGazetteData` plus any webhook that needs Discord cleanup.
pub async fn finalize_rampage(
    pool: &PgPool,
    guild_id: u64,
    end_reason: &str,
    now: DateTime<Utc>,
) -> GooseResult<(GooseGazetteData, Option<GooseRampageWebhook>)> {
    let mut tx = pool.begin().await?;
    let lock_sql = format!(
        "SELECT {RAMPAGE_SELECT_COLS} FROM goose_rampages WHERE guild_id = $1 AND ended_at IS NULL FOR UPDATE"
    );
    let Some(rampage): Option<GooseRampageRow> = sqlx::query_as(sqlx::AssertSqlSafe(lock_sql))
        .bind(guild_id as i64)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Err(GooseError::NotFound(
            "No goose rampage is currently active.".to_string(),
        ));
    };

    let webhook: Option<GooseRampageWebhook> = sqlx::query_as(
        "SELECT rampage_id, webhook_id, webhook_token FROM goose_rampage_webhooks WHERE rampage_id = $1",
    )
    .bind(rampage.id)
    .fetch_optional(&mut *tx)
    .await?;

    let actions_sql = format!(
        "SELECT {ACTION_SELECT_COLS} FROM goose_actions WHERE rampage_id = $1 ORDER BY id ASC"
    );
    let actions: Vec<GooseActionRow> = sqlx::query_as(sqlx::AssertSqlSafe(actions_sql))
        .bind(rampage.id)
        .fetch_all(&mut *tx)
        .await?;

    let mut total_splatted = 0i64;
    let mut total_gifts_dropped = 0i64;
    let mut total_blessings_given = 0i64;
    let mut total_honks = 0i64;
    let mut splat_counts: HashMap<u64, i64> = HashMap::new();
    let mut feed_counts: HashMap<u64, i64> = HashMap::new();
    let mut crew_order: Vec<u64> = Vec::new();
    let mut crew_seen: HashSet<u64> = HashSet::new();

    for action in &actions {
        match action.action_type.as_str() {
            "splat" => {
                total_splatted += 1;
                if let Some(tid) = action.target_id.filter(|&id| id > 0) {
                    *splat_counts.entry(tid as u64).or_insert(0) += 1;
                }
            }
            "gift" => total_gifts_dropped += 1,
            "blessing" => total_blessings_given += 1,
            "honk" => total_honks += 1,
            "feed" => {
                if let Some(aid) = action.actor_id.filter(|&id| id > 0) {
                    let uid = aid as u64;
                    *feed_counts.entry(uid).or_insert(0) += 1;
                    if crew_seen.insert(uid) {
                        crew_order.push(uid);
                    }
                }
            }
            _ => {}
        }
    }

    // Deterministic tie-breaking: highest count, then smallest user ID.
    let nemesis = splat_counts
        .into_iter()
        .max_by(|(id_a, c_a), (id_b, c_b)| c_a.cmp(c_b).then_with(|| id_b.cmp(id_a)))
        .map(|(member_id, count)| GooseAwardHolder { member_id, count });

    let champion = feed_counts
        .into_iter()
        .max_by(|(id_a, c_a), (id_b, c_b)| c_a.cmp(c_b).then_with(|| id_b.cmp(id_a)))
        .map(|(member_id, count)| GooseAwardHolder { member_id, count });

    let peak_chaos_level = compute_chaos_level(rampage.total_feedings);
    let started_dt = parse_utc_iso(&rampage.started_at).unwrap_or(now);
    let duration_minutes = now.signed_duration_since(started_dt).num_minutes().max(1);
    let now_iso = format_utc_iso(now);

    let upd_sql = format!(
        r#"
        UPDATE goose_rampages
        SET ended_at = $2,
            end_reason = $3,
            chaos_level = $4,
            nemesis_id = $5,
            champion_id = $6,
            end_failure_count = 0,
            updated_at = $2
        WHERE id = $1
        RETURNING {RAMPAGE_SELECT_COLS}
        "#
    );
    let finalized: GooseRampageRow = sqlx::query_as(sqlx::AssertSqlSafe(upd_sql))
        .bind(rampage.id)
        .bind(&now_iso)
        .bind(end_reason)
        .bind(peak_chaos_level.as_str())
        .bind(nemesis.as_ref().map(|n| n.member_id as i64))
        .bind(champion.as_ref().map(|c| c.member_id as i64))
        .fetch_one(&mut *tx)
        .await?;

    // Retain the `goose_rampage_webhooks` row until Discord confirms webhook deletion (204/404)
    // so offline force-ends or transient Discord errors never leak temporary webhooks.
    sqlx::query("DELETE FROM goose_activity WHERE guild_id = $1")
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok((
        GooseGazetteData {
            rampage: finalized,
            total_splatted,
            total_gifts_dropped,
            total_blessings_given,
            total_honks,
            nemesis,
            champion,
            goose_crew_member_ids: crew_order,
            peak_chaos_level,
            duration_minutes,
        },
        webhook,
    ))
}

pub async fn increment_end_failure(pool: &PgPool, rampage_id: i64) -> GooseResult<i64> {
    let (count,): (i64,) = sqlx::query_as(
        r#"
        UPDATE goose_rampages
        SET end_failure_count = end_failure_count + 1,
            updated_at = utc_now_iso()
        WHERE id = $1
        RETURNING end_failure_count
        "#,
    )
    .bind(rampage_id)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Self-healing fallback after `MAX_END_RAMPAGE_FAILURES` consecutive finalization errors:
/// force-closes the wedged rampage and cleans up transient webhook & activity rows.
pub async fn force_clear_stuck_rampage(
    pool: &PgPool,
    guild_id: u64,
    rampage_id: i64,
    now: DateTime<Utc>,
) -> GooseResult<Option<GooseRampageWebhook>> {
    let mut tx = pool.begin().await?;
    let now_iso = format_utc_iso(now);
    let updated = sqlx::query(
        r#"
        UPDATE goose_rampages
        SET ended_at = $2,
            end_reason = 'recovery_cleared',
            updated_at = $2
        WHERE id = $1 AND guild_id = $3 AND ended_at IS NULL
        "#,
    )
    .bind(rampage_id)
    .bind(&now_iso)
    .bind(guild_id as i64)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(None);
    }

    let webhook: Option<GooseRampageWebhook> = sqlx::query_as(
        "SELECT rampage_id, webhook_id, webhook_token FROM goose_rampage_webhooks WHERE rampage_id = $1",
    )
    .bind(rampage_id)
    .fetch_optional(&mut *tx)
    .await?;

    // Retain the `goose_rampage_webhooks` row until Discord confirms deletion (204/404).
    sqlx::query("DELETE FROM goose_activity WHERE guild_id = $1")
        .bind(guild_id as i64)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(webhook)
}

pub async fn set_gazette_message(
    pool: &PgPool,
    rampage_id: i64,
    channel_id: u64,
    message_id: u64,
) -> GooseResult<()> {
    sqlx::query(
        r#"
        UPDATE goose_rampages
        SET gazette_channel_id = $2,
            gazette_message_id = $3,
            updated_at = utc_now_iso()
        WHERE id = $1
        "#,
    )
    .bind(rampage_id)
    .bind(channel_id as i64)
    .bind(message_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_rampage_history(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
    offset: i64,
) -> GooseResult<(Vec<GooseRampageRow>, i64)> {
    let lim = limit.clamp(1, 100);
    let off = offset.max(0);

    let (total,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM goose_rampages WHERE guild_id = $1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;

    let sql = format!(
        r#"
        SELECT {RAMPAGE_SELECT_COLS}
        FROM goose_rampages
        WHERE guild_id = $1
        ORDER BY started_at DESC, id DESC
        LIMIT $2 OFFSET $3
        "#
    );
    let rows = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(guild_id as i64)
        .bind(lim)
        .bind(off)
        .fetch_all(pool)
        .await?;

    Ok((rows, total))
}

pub async fn list_rampage_actions(
    pool: &PgPool,
    guild_id: u64,
    rampage_id: i64,
    limit: i64,
    offset: i64,
) -> GooseResult<(Vec<GooseActionRow>, i64)> {
    let lim = limit.clamp(1, 100);
    let off = offset.max(0);

    let (total,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM goose_actions WHERE guild_id = $1 AND rampage_id = $2",
    )
    .bind(guild_id as i64)
    .bind(rampage_id)
    .fetch_one(pool)
    .await?;

    let sql = format!(
        r#"
        SELECT {ACTION_SELECT_COLS}
        FROM goose_actions
        WHERE guild_id = $1 AND rampage_id = $2
        ORDER BY created_at DESC, id DESC
        LIMIT $3 OFFSET $4
        "#
    );
    let rows = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(guild_id as i64)
        .bind(rampage_id)
        .bind(lim)
        .bind(off)
        .fetch_all(pool)
        .await?;

    Ok((rows, total))
}

pub async fn compute_player_stats(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
) -> GooseResult<GoosePlayerStats> {
    let gid = guild_id as i64;
    let uid = member_id as i64;

    let (splatted, gifts, blessings, feedings): (i64, i64, i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COALESCE(SUM(CASE WHEN action_type = 'splat' AND target_id = $2 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN action_type = 'gift' AND target_id = $2 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN action_type = 'blessing' AND target_id = $2 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN action_type = 'feed' AND actor_id = $2 THEN 1 ELSE 0 END), 0)
        FROM goose_actions
        WHERE guild_id = $1 AND (target_id = $2 OR actor_id = $2)
        "#,
    )
    .bind(gid)
    .bind(uid)
    .fetch_one(pool)
    .await?;

    let (nemesis_count, champion_count): (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COALESCE(SUM(CASE WHEN nemesis_id = $2 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN champion_id = $2 THEN 1 ELSE 0 END), 0)
        FROM goose_rampages
        WHERE guild_id = $1 AND ended_at IS NOT NULL AND (nemesis_id = $2 OR champion_id = $2)
        "#,
    )
    .bind(gid)
    .bind(uid)
    .fetch_one(pool)
    .await?;

    let (witnessed,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(DISTINCT rampage_id)
        FROM goose_actions
        WHERE guild_id = $1 AND (target_id = $2 OR actor_id = $2)
        "#,
    )
    .bind(gid)
    .bind(uid)
    .fetch_one(pool)
    .await?;

    Ok(GoosePlayerStats {
        member_id: member_id.to_string(),
        guild_id: guild_id.to_string(),
        total_times_splatted: splatted,
        total_gifts_received: gifts,
        total_blessings_received: blessings,
        total_feedings: feedings,
        times_as_nemesis: nemesis_count,
        times_as_champion: champion_count,
        rampages_witnessed: witnessed,
    })
}
