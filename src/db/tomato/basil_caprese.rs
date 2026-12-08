use chrono::{DateTime, Utc};
use sqlx::PgPool;

use super::economy::MAX_TOMATO_COINS;
use super::inventory::{add_to_inventory_tx, get_item_quantity_tx, remove_from_inventory_tx};
use super::{
    BASIL_BUFF_BONUS_COINS, BASIL_BUFF_MAX_CHARGES, BASIL_SENDER_COINS, BASIL_TARGET_COINS,
    BASIL_WIPE_BONUS_COINS, CAPRESE_CHEF_COINS, CAPRESE_SALAD_COINS, ITEM_FRESH_BASIL,
    ensure_and_lock_stats_rows, ensure_stats_row,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TomatoPlayMode {
    Full,
    BasilOnly,
    OptedOut,
}

impl TomatoPlayMode {
    pub fn from_flags(opted_out: bool, basil_only: bool) -> Self {
        if opted_out {
            Self::OptedOut
        } else if basil_only {
            Self::BasilOnly
        } else {
            Self::Full
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "🍅 Full Tomato Game",
            Self::BasilOnly => "🌿 Basil Only (Cozy Mode)",
            Self::OptedOut => "🛡️ Opted Out",
        }
    }
}

async fn clear_splatted_states_for_scope_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<()> {
    if let Some(net_id) = scope_key
        .strip_prefix("net:")
        .and_then(|s| s.parse::<i64>().ok())
    {
        sqlx::query(
            r#"
            DELETE FROM tomato_splatted_states
            WHERE user_id = $1
              AND (
                  guild_id = $2
                  OR guild_id IN (SELECT guild_id FROM guilds WHERE network_id = $3)
              )
            "#,
        )
        .bind(user_id as i64)
        .bind(guild_id as i64)
        .bind(net_id)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query("DELETE FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2")
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Persist a user's chosen play mode (`Full`, `BasilOnly`, or `OptedOut`) in `scope_key`,
/// clearing any active cosmetic splat state across `guild_id` (and all guilds sharing `scope_key`
/// when `scope_key = 'net:<id>'`) when leaving Full mode.
pub async fn set_play_mode(
    pool: &PgPool,
    scope_key: &str,
    guild_id: u64,
    user_id: u64,
    mode: TomatoPlayMode,
) -> sqlx::Result<TomatoPlayMode> {
    let (opted_out, basil_only, clear_splat) = match mode {
        TomatoPlayMode::Full => (false, false, false),
        TomatoPlayMode::BasilOnly => (false, true, true),
        TomatoPlayMode::OptedOut => (true, false, true),
    };
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET opted_out = $1,
            basil_only = $2,
            splatted_until = CASE WHEN $3 THEN NULL ELSE splatted_until END,
            updated_at = utc_now_iso()
        WHERE scope_key = $4 AND user_id = $5
        "#,
    )
    .bind(opted_out)
    .bind(basil_only)
    .bind(clear_splat)
    .bind(scope_key)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    if clear_splat {
        clear_splatted_states_for_scope_tx(&mut tx, scope_key, guild_id, user_id).await?;
    }

    tx.commit().await?;
    Ok(mode)
}

/// Toggle a user's Tomato Game opt-out status in `scope_key` and return the new state (`true` = opted out).
pub async fn toggle_opt_out(
    pool: &PgPool,
    scope_key: &str,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;

    let (opted_out,): (bool,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET opted_out = NOT opted_out,
            basil_only = FALSE,
            splatted_until = CASE WHEN NOT opted_out THEN NULL ELSE splatted_until END,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        RETURNING opted_out
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if opted_out {
        clear_splatted_states_for_scope_tx(&mut tx, scope_key, guild_id, user_id).await?;
    }

    tx.commit().await?;
    Ok(opted_out)
}

/// Read the current per-guild `splatted_until` timestamp for `user_id` in `guild_id`.
pub async fn get_user_splatted_until(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT splatted_until FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(ts,)| ts))
}

/// List every `guild_id` where `user_id` currently has a `tomato_splatted_states` row.
pub async fn list_user_splatted_guilds(pool: &PgPool, user_id: u64) -> sqlx::Result<Vec<u64>> {
    let rows: Vec<(i64,)> =
        sqlx::query_as("SELECT guild_id FROM tomato_splatted_states WHERE user_id = $1")
            .bind(user_id as i64)
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(gid,)| u64::try_from(gid).ok())
        .collect())
}

/// Persist a visible per-guild `🍅 SPLATTED` expiration timestamp ONLY if the member is in Full Game mode.
pub async fn mark_user_splatted(
    pool: &PgPool,
    scope_key: &str,
    guild_id: u64,
    user_id: u64,
    until_rfc3339: &str,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, user_id).await?;
    let (opted_out, basil_only): (bool, bool) = sqlx::query_as(
        "SELECT opted_out, basil_only FROM tomato_stats WHERE scope_key = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if opted_out || basil_only {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        r#"
        INSERT INTO tomato_splatted_states (guild_id, user_id, splatted_until, updated_at)
        VALUES ($1, $2, $3, utc_now_iso())
        ON CONFLICT (guild_id, user_id) DO UPDATE SET
            splatted_until = EXCLUDED.splatted_until,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(until_rfc3339)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Write an already-expired sentinel timestamp (`1970-01-01T00:00:00Z`) on transient role-removal failure.
pub async fn mark_splatted_retry_pending(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO tomato_splatted_states (guild_id, user_id, splatted_until, updated_at)
        VALUES ($1, $2, '1970-01-01T00:00:00Z', utc_now_iso())
        ON CONFLICT (guild_id, user_id) DO NOTHING
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Clear a member's persisted per-guild `splatted_until` status unconditionally.
pub async fn clear_user_splatted(pool: &PgPool, guild_id: u64, user_id: u64) -> sqlx::Result<bool> {
    let res =
        sqlx::query("DELETE FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2")
            .bind(guild_id as i64)
            .bind(user_id as i64)
            .execute(pool)
            .await?;
    Ok(res.rows_affected() > 0)
}

/// Clear per-guild `splatted_until` ONLY if it is still expired (`<= now_iso`).
pub async fn clear_expired_user_splatted(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    now_iso: &str,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        "DELETE FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2 AND splatted_until <= $3",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(now_iso)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Check whether `user_id` currently has an expired `splatted_until` in `guild_id` (`<= now_iso`).
pub async fn has_expired_splat(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    now_iso: &str,
) -> sqlx::Result<bool> {
    let row: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2 AND splatted_until <= $3",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(now_iso)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// List members currently holding an active `🍅 SPLATTED` status in `guild_id` (`splatted_until > now_iso`).
pub async fn list_active_splatted_users(
    pool: &PgPool,
    guild_id: u64,
    now_iso: &str,
) -> sqlx::Result<Vec<(u64, String)>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        r#"
        SELECT user_id, splatted_until
        FROM tomato_splatted_states
        WHERE guild_id = $1 AND splatted_until > $2
        ORDER BY splatted_until DESC
        LIMIT 50
        "#,
    )
    .bind(guild_id as i64)
    .bind(now_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, ts)| u64::try_from(id).ok().map(|uid| (uid, ts)))
        .collect())
}

/// List members in `guild_id` whose temporary `🍅 SPLATTED` status has expired (`splatted_until <= now_iso`).
pub async fn list_expired_splatted_users(
    pool: &PgPool,
    guild_id: u64,
    now_iso: &str,
) -> sqlx::Result<Vec<u64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT user_id
        FROM tomato_splatted_states
        WHERE guild_id = $1 AND splatted_until <= $2
        LIMIT 100
        "#,
    )
    .bind(guild_id as i64)
    .bind(now_iso)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id,)| u64::try_from(id).ok())
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BasilGarnishResult {
    Garnished {
        sender_remaining: i64,
        target_buff_charges: i64,
        buff_capped: bool,
        target_coins_added: i64,
        sender_coins_added: i64,
        wiped_splat: bool,
        had_splat_record: bool,
    },
    NoBasil,
}

/// Atomically consume 1 `Fresh Basil` from `sender_id` and garnish `target_id` (clearing any
/// per-guild splat in `guild_id`).
pub async fn record_basil_garnish(
    pool: &PgPool,
    scope_key: &str,
    guild_id: u64,
    sender_id: u64,
    target_id: u64,
    now: DateTime<Utc>,
) -> sqlx::Result<BasilGarnishResult> {
    if sender_id == target_id {
        return Ok(BasilGarnishResult::NoBasil);
    }
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[sender_id, target_id]).await?;

    let removed =
        remove_from_inventory_tx(&mut tx, scope_key, sender_id, ITEM_FRESH_BASIL, 1).await?;
    if !removed {
        tx.commit().await?;
        return Ok(BasilGarnishResult::NoBasil);
    }

    let (prev_charges,): (i64,) = sqlx::query_as(
        "SELECT basil_buff_charges FROM tomato_stats WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(scope_key)
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let prev_splat: Option<(String,)> = sqlx::query_as(
        "SELECT splatted_until FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2 FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(target_id as i64)
    .fetch_optional(&mut *tx)
    .await?;

    let had_splat_record = prev_splat.is_some();
    let wiped_splat = prev_splat
        .as_ref()
        .and_then(|(s,)| DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|dt| dt.with_timezone(&Utc) > now);
    let sender_coins_added = if wiped_splat {
        BASIL_SENDER_COINS + BASIL_WIPE_BONUS_COINS
    } else {
        BASIL_SENDER_COINS
    };

    let buff_capped = prev_charges >= BASIL_BUFF_MAX_CHARGES;
    let next_charges = (prev_charges + 1).min(BASIL_BUFF_MAX_CHARGES);

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            basil_given = basil_given + 1,
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(sender_coins_added)
    .bind(MAX_TOMATO_COINS)
    .bind(scope_key)
    .bind(sender_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            basil_received = basil_received + 1,
            basil_buff_charges = $3,
            updated_at = utc_now_iso()
        WHERE scope_key = $4 AND user_id = $5
        "#,
    )
    .bind(BASIL_TARGET_COINS)
    .bind(MAX_TOMATO_COINS)
    .bind(next_charges)
    .bind(scope_key)
    .bind(target_id as i64)
    .execute(&mut *tx)
    .await?;

    if had_splat_record {
        sqlx::query("DELETE FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2")
            .bind(guild_id as i64)
            .bind(target_id as i64)
            .execute(&mut *tx)
            .await?;
    }

    let sender_remaining =
        get_item_quantity_tx(&mut tx, scope_key, sender_id, ITEM_FRESH_BASIL).await?;
    tx.commit().await?;
    Ok(BasilGarnishResult::Garnished {
        sender_remaining,
        target_buff_charges: next_charges,
        buff_capped,
        target_coins_added: BASIL_TARGET_COINS,
        sender_coins_added,
        wiped_splat,
        had_splat_record,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapreseComboResult {
    pub chef_ids: Vec<u64>,
    pub chef_coins_each: i64,
    pub salad_coins: i64,
}

/// Atomically reward all contributing chefs and the "salad" target for a 5-Star Caprese Salad.
pub async fn record_caprese_combo(
    pool: &PgPool,
    scope_key: &str,
    guild_id: u64,
    chef_ids: &[u64],
    target_id: u64,
) -> sqlx::Result<CapreseComboResult> {
    let mut unique_chefs: Vec<u64> = Vec::new();
    for &uid in chef_ids {
        if uid != target_id && !unique_chefs.contains(&uid) {
            unique_chefs.push(uid);
        }
    }

    let mut lock_ids: Vec<u64> = Vec::with_capacity(unique_chefs.len() + 1);
    lock_ids.push(target_id);
    lock_ids.extend(unique_chefs.iter().copied());

    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &lock_ids).await?;
    for &cid in &unique_chefs {
        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = LEAST(coins + $1, $2),
                caprese_plated = caprese_plated + 1,
                updated_at = utc_now_iso()
            WHERE scope_key = $3 AND user_id = $4
            "#,
        )
        .bind(CAPRESE_CHEF_COINS)
        .bind(MAX_TOMATO_COINS)
        .bind(scope_key)
        .bind(cid as i64)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(CAPRESE_SALAD_COINS)
    .bind(MAX_TOMATO_COINS)
    .bind(scope_key)
    .bind(target_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM tomato_splatted_states WHERE guild_id = $1 AND user_id = $2")
        .bind(guild_id as i64)
        .bind(target_id as i64)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(CapreseComboResult {
        chef_ids: unique_chefs,
        chef_coins_each: CAPRESE_CHEF_COINS,
        salad_coins: CAPRESE_SALAD_COINS,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapreseRushChefPayout {
    pub user_id: u64,
    pub base_coins: i64,
    pub teamwork_coins: i64,
    pub basil_bonus_coins: i64,
    pub total_coins: i64,
    pub plates_credited: i64,
    pub got_mvp_basil: bool,
}

/// Atomically settle a completed `/caprese` Kitchen Rush across all participating chefs.
pub async fn record_caprese_rush_payouts(
    pool: &PgPool,
    scope_key: &str,
    participants: &[(u64, i64)],
    total_plates: i64,
    mvp_user_id: Option<u64>,
) -> sqlx::Result<Vec<CapreseRushChefPayout>> {
    if total_plates <= 0 || participants.is_empty() {
        return Ok(Vec::new());
    }

    let mut unique: Vec<(u64, i64)> = Vec::with_capacity(participants.len());
    for &(uid, raw_plates) in participants {
        if raw_plates <= 0 {
            continue;
        }
        if let Some(existing) = unique.iter_mut().find(|(id, _)| *id == uid) {
            existing.1 = existing.1.max(raw_plates);
        } else {
            unique.push((uid, raw_plates));
        }
    }
    if unique.is_empty() {
        return Ok(Vec::new());
    }

    let teamwork_coins = if unique.len() >= 2 { 10 } else { 0 };
    let award_mvp_basil = total_plates >= 3 && unique.len() >= 2;

    let lock_ids: Vec<u64> = unique.iter().map(|(uid, _)| *uid).collect();
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &lock_ids).await?;
    let mut payouts = Vec::with_capacity(unique.len());

    for (uid, raw_plates) in unique {
        let (buff_charges,): (i64,) = sqlx::query_as(
            "SELECT basil_buff_charges FROM tomato_stats WHERE scope_key = $1 AND user_id = $2",
        )
        .bind(scope_key)
        .bind(uid as i64)
        .fetch_one(&mut *tx)
        .await?;

        let (basil_bonus_coins, next_charges) = if buff_charges > 0 {
            (BASIL_BUFF_BONUS_COINS, buff_charges - 1)
        } else {
            (0, 0)
        };
        let plates_credited = raw_plates.clamp(1, total_plates);
        let base_coins = plates_credited.saturating_mul(8).clamp(8, 60);
        let total_coins = base_coins
            .saturating_add(teamwork_coins)
            .saturating_add(basil_bonus_coins)
            .min(MAX_TOMATO_COINS);

        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = LEAST(coins + $1, $2),
                caprese_plated = caprese_plated + $3,
                basil_buff_charges = $4,
                updated_at = utc_now_iso()
            WHERE scope_key = $5 AND user_id = $6
            "#,
        )
        .bind(total_coins)
        .bind(MAX_TOMATO_COINS)
        .bind(plates_credited)
        .bind(next_charges)
        .bind(scope_key)
        .bind(uid as i64)
        .execute(&mut *tx)
        .await?;

        let got_mvp_basil = award_mvp_basil && mvp_user_id == Some(uid);
        if got_mvp_basil {
            add_to_inventory_tx(&mut tx, scope_key, uid, ITEM_FRESH_BASIL, 1).await?;
        }

        payouts.push(CapreseRushChefPayout {
            user_id: uid,
            base_coins,
            teamwork_coins,
            basil_bonus_coins,
            total_coins,
            plates_credited,
            got_mvp_basil,
        });
    }

    tx.commit().await?;
    Ok(payouts)
}
