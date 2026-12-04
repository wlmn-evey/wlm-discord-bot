use chrono::{DateTime, Duration, Utc};
use rand::Rng;
use serde::Serialize;
use sqlx::PgPool;

use crate::serde_snowflake;

use super::{BOOMERANG_MAX_USES, GooseAmmoType, GooseError, GooseResult, format_utc_iso};

const ARSENAL_SELECT_COLS: &str = "\
    id, guild_id, member_id, ammo_type, quantity, remaining_uses, \
    expires_at, source_rampage_id, created_at, updated_at";

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct GooseArsenalRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub member_id: i64,
    pub ammo_type: String,
    pub quantity: i64,
    pub remaining_uses: Option<i64>,
    pub expires_at: String,
    pub source_rampage_id: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

impl GooseArsenalRow {
    pub fn parsed_ammo_type(&self) -> Option<GooseAmmoType> {
        GooseAmmoType::from_str_key(&self.ammo_type)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GooseAmmoConsumeResult {
    pub ammo_type: GooseAmmoType,
    pub remaining_quantity: i64,
    pub remaining_uses: Option<i64>,
    pub original_expires_at: String,
}

/// Grant `quantity` units of `ammo_type` to `member_id` in `guild_id`, accumulating onto any
/// existing non-expired stack (or replacing an expired stack cleanly) and setting `expires_at`.
#[allow(clippy::too_many_arguments)]
pub async fn grant_ammo(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    ammo_type: GooseAmmoType,
    quantity: i64,
    source_rampage_id: Option<i64>,
    expiry_hours: i64,
    now: DateTime<Utc>,
) -> GooseResult<GooseArsenalRow> {
    let add_qty = quantity.max(1);
    let now_iso = format_utc_iso(now);
    let expires_iso = format_utc_iso(now + Duration::hours(expiry_hours.max(1)));
    let default_uses = ammo_type.max_uses();

    let sql = format!(
        r#"
        INSERT INTO goose_arsenal (
            guild_id, member_id, ammo_type, quantity, remaining_uses,
            expires_at, source_rampage_id, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)
        ON CONFLICT (guild_id, member_id, ammo_type) DO UPDATE SET
            quantity = CASE
                WHEN goose_arsenal.expires_at <= $8 OR goose_arsenal.quantity <= 0 THEN EXCLUDED.quantity
                ELSE goose_arsenal.quantity + EXCLUDED.quantity
            END,
            remaining_uses = CASE
                WHEN goose_arsenal.expires_at <= $8 OR goose_arsenal.quantity <= 0 THEN EXCLUDED.remaining_uses
                ELSE COALESCE(goose_arsenal.remaining_uses, EXCLUDED.remaining_uses)
            END,
            expires_at = EXCLUDED.expires_at,
            source_rampage_id = COALESCE(EXCLUDED.source_rampage_id, goose_arsenal.source_rampage_id),
            updated_at = $8
        RETURNING {ARSENAL_SELECT_COLS}
        "#
    );

    let row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(guild_id as i64)
        .bind(member_id as i64)
        .bind(ammo_type.as_str())
        .bind(add_qty)
        .bind(default_uses)
        .bind(&expires_iso)
        .bind(source_rampage_id)
        .bind(&now_iso)
        .fetch_one(pool)
        .await?;

    Ok(row)
}

/// Grant a randomly selected Goose ammo type (and randomized drop quantity) to a member.
pub async fn grant_random_ammo(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    source_rampage_id: Option<i64>,
    expiry_hours: i64,
    now: DateTime<Utc>,
) -> GooseResult<(GooseAmmoType, i64, GooseArsenalRow)> {
    grant_random_ammo_from_pool(
        pool,
        guild_id,
        member_id,
        &GooseAmmoType::ALL,
        source_rampage_id,
        expiry_hours,
        now,
    )
    .await
}

/// Grant a randomly selected Goose ammo type from `allowed_pool` (falls back to `ALL` if empty).
#[allow(clippy::too_many_arguments)]
pub async fn grant_random_ammo_from_pool(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    allowed_pool: &[GooseAmmoType],
    source_rampage_id: Option<i64>,
    expiry_hours: i64,
    now: DateTime<Utc>,
) -> GooseResult<(GooseAmmoType, i64, GooseArsenalRow)> {
    let candidates = if allowed_pool.is_empty() {
        &GooseAmmoType::ALL[..]
    } else {
        allowed_pool
    };
    let (ammo_type, drop_qty) = {
        let mut rng = rand::rng();
        let idx = rng.random_range(0..candidates.len());
        let ammo = candidates[idx];
        let qty = rng.random_range(1..=ammo.max_quantity_per_drop());
        (ammo, qty)
    };
    let row = grant_ammo(
        pool,
        guild_id,
        member_id,
        ammo_type,
        drop_qty,
        source_rampage_id,
        expiry_hours,
        now,
    )
    .await?;
    Ok((ammo_type, drop_qty, row))
}

/// Best-effort refund of one unit of non-boomerang ammo (e.g., when a Stealth Tomato channel send
/// fails after atomic consumption). Always preserves `original_expires_at` even if the last unit
/// was consumed and purged so failed sends can never extend nearly-expired ammo back to 72h.
pub async fn refund_ammo(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    ammo_type: GooseAmmoType,
    original_expires_at: &str,
    now: DateTime<Utc>,
) -> GooseResult<()> {
    let now_iso = format_utc_iso(now);
    if original_expires_at <= now_iso.as_str() {
        return Ok(());
    }
    let default_uses = ammo_type.max_uses();
    sqlx::query(
        r#"
        INSERT INTO goose_arsenal (
            guild_id, member_id, ammo_type, quantity, remaining_uses,
            expires_at, source_rampage_id, created_at, updated_at
        )
        VALUES ($1, $2, $3, 1, $4, $5, NULL, $6, $6)
        ON CONFLICT (guild_id, member_id, ammo_type) DO UPDATE SET
            quantity = CASE
                WHEN goose_arsenal.quantity <= 0 OR goose_arsenal.expires_at <= $6 THEN 1
                ELSE goose_arsenal.quantity + 1
            END,
            remaining_uses = CASE
                WHEN goose_arsenal.quantity <= 0 OR goose_arsenal.expires_at <= $6 THEN EXCLUDED.remaining_uses
                ELSE COALESCE(goose_arsenal.remaining_uses, EXCLUDED.remaining_uses)
            END,
            expires_at = CASE
                WHEN goose_arsenal.quantity <= 0 OR goose_arsenal.expires_at <= $6 THEN EXCLUDED.expires_at
                ELSE goose_arsenal.expires_at
            END,
            updated_at = $6
        "#,
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(ammo_type.as_str())
    .bind(default_uses)
    .bind(original_expires_at)
    .bind(&now_iso)
    .execute(pool)
    .await?;

    Ok(())
}

/// List a player's active, non-expired Goose ammo sorted by soonest expiry first.
pub async fn list_player_arsenal(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    now: DateTime<Utc>,
) -> GooseResult<Vec<GooseArsenalRow>> {
    let now_iso = format_utc_iso(now);
    let sql = format!(
        r#"
        SELECT {ARSENAL_SELECT_COLS}
        FROM goose_arsenal
        WHERE guild_id = $1 AND member_id = $2 AND quantity > 0 AND expires_at > $3
        ORDER BY expires_at ASC, ammo_type ASC
        "#
    );
    let rows = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(guild_id as i64)
        .bind(member_id as i64)
        .bind(&now_iso)
        .fetch_all(pool)
        .await?;
    Ok(rows)
}

/// Fast read-only pre-check confirming whether `member_id` currently owns at least one non-expired
/// unit of `ammo_type` (used before publicly deferring `/goose use` so missing/expired rejections
/// stay cleanly ephemeral; `consume_ammo` still enforces stock atomically).
pub async fn check_ammo_available(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    ammo_type: GooseAmmoType,
    now: DateTime<Utc>,
) -> GooseResult<()> {
    let now_iso = format_utc_iso(now);
    let existing: Option<(i64, String)> = sqlx::query_as(
        "SELECT quantity, expires_at FROM goose_arsenal WHERE guild_id = $1 AND member_id = $2 AND ammo_type = $3",
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(ammo_type.as_str())
    .fetch_optional(pool)
    .await?;

    match existing {
        Some((qty, exp)) if qty > 0 && exp > now_iso => Ok(()),
        Some((qty, exp)) if qty > 0 && exp <= now_iso => Err(GooseError::AmmoExpired(format!(
            "Your **{}** expired before you could use it!",
            ammo_type.display_name()
        ))),
        _ => Err(GooseError::NoAmmo(format!(
            "You don't have any **{} {}** in your Goose Arsenal.",
            ammo_type.emoji(),
            ammo_type.display_name()
        ))),
    }
}

/// Atomically consume one use of `ammo_type` for `member_id` in `guild_id`.
/// Uses a single conditional `UPDATE` guarded by `quantity > 0 AND expires_at > $now` so
/// concurrent commands can never double-spend the final unit.
pub async fn consume_ammo(
    pool: &PgPool,
    guild_id: u64,
    member_id: u64,
    ammo_type: GooseAmmoType,
    now: DateTime<Utc>,
) -> GooseResult<GooseAmmoConsumeResult> {
    let now_iso = format_utc_iso(now);

    let updated: Option<GooseArsenalRow> = if ammo_type == GooseAmmoType::BoomerangTomato {
        let sql = format!(
            r#"
            UPDATE goose_arsenal
            SET quantity = CASE
                    WHEN COALESCE(remaining_uses, $4) - 1 <= 0 THEN quantity - 1
                    ELSE quantity
                END,
                remaining_uses = CASE
                    WHEN COALESCE(remaining_uses, $4) - 1 <= 0 THEN
                        CASE WHEN quantity - 1 > 0 THEN $4 ELSE NULL END
                    ELSE COALESCE(remaining_uses, $4) - 1
                END,
                updated_at = $5
            WHERE guild_id = $1
              AND member_id = $2
              AND ammo_type = $3
              AND quantity > 0
              AND expires_at > $5
            RETURNING {ARSENAL_SELECT_COLS}
            "#
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(guild_id as i64)
            .bind(member_id as i64)
            .bind(ammo_type.as_str())
            .bind(BOOMERANG_MAX_USES)
            .bind(&now_iso)
            .fetch_optional(pool)
            .await?
    } else {
        let sql = format!(
            r#"
            UPDATE goose_arsenal
            SET quantity = quantity - 1,
                updated_at = $4
            WHERE guild_id = $1
              AND member_id = $2
              AND ammo_type = $3
              AND quantity > 0
              AND expires_at > $4
            RETURNING {ARSENAL_SELECT_COLS}
            "#
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(guild_id as i64)
            .bind(member_id as i64)
            .bind(ammo_type.as_str())
            .bind(&now_iso)
            .fetch_optional(pool)
            .await?
    };

    if let Some(row) = updated {
        return Ok(GooseAmmoConsumeResult {
            ammo_type,
            remaining_quantity: row.quantity,
            remaining_uses: row.remaining_uses,
            original_expires_at: row.expires_at,
        });
    }

    // Distinguish expired ammo from missing ammo for clearer user feedback.
    let existing: Option<(i64, String)> = sqlx::query_as(
        "SELECT quantity, expires_at FROM goose_arsenal WHERE guild_id = $1 AND member_id = $2 AND ammo_type = $3",
    )
    .bind(guild_id as i64)
    .bind(member_id as i64)
    .bind(ammo_type.as_str())
    .fetch_optional(pool)
    .await?;

    if let Some((qty, exp)) = existing
        && qty > 0
        && exp <= now_iso
    {
        return Err(GooseError::AmmoExpired(format!(
            "Your **{}** expired before you could use it!",
            ammo_type.display_name()
        )));
    }

    Err(GooseError::NoAmmo(format!(
        "You don't have any **{} {}** in your Goose Arsenal.",
        ammo_type.emoji(),
        ammo_type.display_name()
    )))
}

/// Delete expired or zero-quantity arsenal entries across all guilds.
pub async fn cleanup_expired_arsenal(pool: &PgPool, now: DateTime<Utc>) -> GooseResult<u64> {
    let now_iso = format_utc_iso(now);
    let res = sqlx::query("DELETE FROM goose_arsenal WHERE expires_at <= $1 OR quantity <= 0")
        .bind(&now_iso)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Delete expired or zero-quantity arsenal entries strictly within a single guild.
pub async fn cleanup_expired_arsenal_for_guild(
    pool: &PgPool,
    guild_id: u64,
    now: DateTime<Utc>,
) -> GooseResult<u64> {
    let now_iso = format_utc_iso(now);
    let res = sqlx::query(
        "DELETE FROM goose_arsenal WHERE guild_id = $1 AND (expires_at <= $2 OR quantity <= 0)",
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
