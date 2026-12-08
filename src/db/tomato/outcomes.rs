use chrono::{DateTime, Utc};
use sqlx::PgPool;

use super::economy::MAX_TOMATO_COINS;
use super::inventory::{add_to_inventory_tx, remove_from_inventory_tx};
use super::{
    BASIL_BUFF_BONUS_COINS, ITEM_TOMATO_UMBRELLA, ensure_and_lock_stats_rows, ensure_stats_row,
};

/// Maximum hot-hand streak bonus coins per landed throw (`GAME-06`): capped at `+15c` so a
/// Regular Tomato hit pays at most `30c` (`15c` base + `15c` streak), strictly below its `40c`
/// shop replacement cost so throw/basil cycles cannot self-fund infinitely.
pub const MAX_HIT_STREAK_BONUS_COINS: i64 = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThrowHitOutcome {
    pub hit_streak: i64,
    pub streak_bonus_coins: i64,
    pub basil_bonus_coins: i64,
    pub total_coins_earned: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DodgeOutcome {
    pub dodge_streak: i64,
    pub best_dodge_streak: i64,
    pub basil_bonus_coins: i64,
    pub total_coins_earned: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfectCatchOutcome {
    pub dodge_streak: i64,
    pub is_new_pb: bool,
    pub fastest_dodge_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuelSettlement {
    pub paid_amount: i64,
    pub winner_balance: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DuelEscrowRow {
    pub id: i64,
    pub scope_key: String,
    pub guild_id: i64,
    pub challenger_id: i64,
    pub opponent_id: i64,
    pub wager_coins: i64,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuelEscrowResult {
    /// Wager deducted from both duelists and persisted in `tomato_duel_escrows`
    /// (`None` when `wager == 0` for a friendly wagerless duel).
    Escrowed(Option<i64>),
    /// At least one duelist lacked sufficient coins; transaction rolled back.
    InsufficientFunds,
}

/// Lock existing `tomato_stats` rows in ascending `user_id` order WITHOUT creating missing rows,
/// preventing duel settlement or escrow refunds from resurrecting GDPR-erased `tomato_stats` rows.
async fn lock_existing_stats_rows(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    user_ids: &[u64],
) -> sqlx::Result<()> {
    let mut sorted: Vec<i64> = user_ids.iter().map(|&id| id as i64).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"
        SELECT user_id
        FROM tomato_stats
        WHERE scope_key = $1 AND user_id = ANY($2)
        ORDER BY user_id ASC
        FOR UPDATE
        "#,
    )
    .bind(scope_key)
    .bind(&sorted)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Atomically record a landed throw.
pub async fn record_throw_hit(
    pool: &PgPool,
    scope_key: &str,
    thrower_id: u64,
    target_id: u64,
    base_coins: i64,
    count_target_hit: bool,
) -> sqlx::Result<ThrowHitOutcome> {
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[thrower_id, target_id]).await?;

    let (prev_streak, prev_buff): (i64, i64) = sqlx::query_as(
        "SELECT current_hit_streak, basil_buff_charges FROM tomato_stats WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(scope_key)
    .bind(thrower_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let hit_streak = prev_streak.saturating_add(1);
    let streak_bonus_coins = if hit_streak >= 3 {
        (5 * (hit_streak - 2)).clamp(5, MAX_HIT_STREAK_BONUS_COINS)
    } else {
        0
    };
    let (basil_bonus_coins, next_buff) = if prev_buff > 0 {
        (BASIL_BUFF_BONUS_COINS, prev_buff - 1)
    } else {
        (0, 0)
    };
    let total_coins_earned = base_coins
        .max(0)
        .saturating_add(streak_bonus_coins)
        .saturating_add(basil_bonus_coins)
        .min(MAX_TOMATO_COINS);

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            tomatoes_landed = tomatoes_landed + 1,
            coins = LEAST(coins + $1, $2),
            current_hit_streak = $3,
            best_hit_streak = GREATEST(best_hit_streak, $3),
            basil_buff_charges = $4,
            updated_at = utc_now_iso()
        WHERE scope_key = $5 AND user_id = $6
        "#,
    )
    .bind(total_coins_earned)
    .bind(MAX_TOMATO_COINS)
    .bind(hit_streak)
    .bind(next_buff)
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    if count_target_hit {
        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET times_hit = times_hit + 1,
                current_dodge_streak = 0,
                updated_at = utc_now_iso()
            WHERE scope_key = $1 AND user_id = $2
            "#,
        )
        .bind(scope_key)
        .bind(target_id as i64)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(ThrowHitOutcome {
        hit_streak,
        streak_bonus_coins,
        basil_bonus_coins,
        total_coins_earned,
    })
}

/// Atomically record a standard dodge.
pub async fn record_throw_dodge(
    pool: &PgPool,
    scope_key: &str,
    thrower_id: u64,
    target_id: u64,
    dodge_coins: i64,
) -> sqlx::Result<DodgeOutcome> {
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[thrower_id, target_id]).await?;

    let (prev_buff,): (i64,) = sqlx::query_as(
        "SELECT basil_buff_charges FROM tomato_stats WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(scope_key)
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;
    let (basil_bonus_coins, next_buff) = if prev_buff > 0 {
        (BASIL_BUFF_BONUS_COINS, prev_buff - 1)
    } else {
        (0, 0)
    };
    let total_coins_earned = dodge_coins
        .max(0)
        .saturating_add(basil_bonus_coins)
        .min(MAX_TOMATO_COINS);

    let (dodge_streak, best_dodge_streak): (i64, i64) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET tomatoes_dodged = tomatoes_dodged + 1,
            coins = LEAST(coins + $1, $2),
            current_dodge_streak = current_dodge_streak + 1,
            best_dodge_streak = GREATEST(best_dodge_streak, current_dodge_streak + 1),
            basil_buff_charges = $3,
            updated_at = utc_now_iso()
        WHERE scope_key = $4 AND user_id = $5
        RETURNING current_dodge_streak, best_dodge_streak
        "#,
    )
    .bind(total_coins_earned)
    .bind(MAX_TOMATO_COINS)
    .bind(next_buff)
    .bind(scope_key)
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        "#,
    )
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DodgeOutcome {
        dodge_streak,
        best_dodge_streak,
        basil_bonus_coins,
        total_coins_earned,
    })
}

/// Atomically record a reflex Perfect Catch.
pub async fn record_perfect_catch(
    pool: &PgPool,
    scope_key: &str,
    thrower_id: u64,
    target_id: u64,
    item_name: &str,
    elapsed_ms: i64,
) -> sqlx::Result<PerfectCatchOutcome> {
    let clamped_ms = elapsed_ms.max(1);
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[thrower_id, target_id]).await?;

    let (prev_fastest,): (Option<i64>,) = sqlx::query_as(
        "SELECT fastest_dodge_ms FROM tomato_stats WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(scope_key)
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let is_new_pb = prev_fastest.is_none_or(|prev| clamped_ms < prev);
    let fastest_dodge_ms = prev_fastest
        .map(|p| p.min(clamped_ms))
        .unwrap_or(clamped_ms);

    let (dodge_streak,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET tomatoes_dodged = tomatoes_dodged + 1,
            perfect_catches = perfect_catches + 1,
            fastest_dodge_ms = $1,
            current_dodge_streak = current_dodge_streak + 1,
            best_dodge_streak = GREATEST(best_dodge_streak, current_dodge_streak + 1),
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3
        RETURNING current_dodge_streak
        "#,
    )
    .bind(fastest_dodge_ms)
    .bind(scope_key)
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    add_to_inventory_tx(&mut tx, scope_key, target_id, item_name, 1).await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        "#,
    )
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(PerfectCatchOutcome {
        dodge_streak,
        is_new_pb,
        fastest_dodge_ms,
    })
}

/// Atomically check & consume one `Tomato Umbrella` from `target_id`.
pub async fn record_umbrella_block(
    pool: &PgPool,
    scope_key: &str,
    thrower_id: u64,
    target_id: u64,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[thrower_id, target_id]).await?;

    let consumed =
        remove_from_inventory_tx(&mut tx, scope_key, target_id, ITEM_TOMATO_UMBRELLA, 1).await?;
    if !consumed {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        "#,
    )
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Record a Rotten Tomato backfire.
pub async fn record_backfire(pool: &PgPool, scope_key: &str, thrower_id: u64) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, thrower_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        "#,
    )
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Record a Mystery Tomato boomerang.
pub async fn record_boomerang(pool: &PgPool, scope_key: &str, thrower_id: u64) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, thrower_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            times_hit = times_hit + 1,
            current_hit_streak = 0,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        "#,
    )
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Record a Mystery Tomato Confetti Dud.
pub async fn record_confetti_dud(
    pool: &PgPool,
    scope_key: &str,
    thrower_id: u64,
    consolation_coins: i64,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, scope_key, thrower_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            coins = LEAST(coins + $1, $2),
            current_hit_streak = 0,
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(consolation_coins.clamp(0, MAX_TOMATO_COINS))
    .bind(MAX_TOMATO_COINS)
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Record a Mystery Tomato Coin Piñata.
pub async fn record_mystery_pinata(
    pool: &PgPool,
    scope_key: &str,
    thrower_id: u64,
    target_id: u64,
    coins_each: i64,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[thrower_id, target_id]).await?;

    let amt = coins_each.clamp(0, MAX_TOMATO_COINS);
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            tomatoes_landed = tomatoes_landed + 1,
            coins = LEAST(coins + $1, $2),
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(amt)
    .bind(MAX_TOMATO_COINS)
    .bind(scope_key)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(amt)
    .bind(MAX_TOMATO_COINS)
    .bind(scope_key)
    .bind(target_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

async fn find_latest_active_duel_escrow(
    pool: &PgPool,
    scope_key: &str,
    user_a: u64,
    user_b: u64,
    wager: i64,
) -> sqlx::Result<Option<i64>> {
    let row: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT id
        FROM tomato_duel_escrows
        WHERE scope_key = $1
          AND status = 'active'
          AND wager_coins = $2
          AND (
              (challenger_id = $3 AND opponent_id = $4)
              OR (challenger_id = $4 AND opponent_id = $3)
          )
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(scope_key)
    .bind(wager)
    .bind(user_a as i64)
    .bind(user_b as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id,)| id))
}

/// Atomically escrow `wager` coins from BOTH duelists upon duel acceptance and persist an
/// `'active'` ledger row in `tomato_duel_escrows` (`CHAOS-08 / GAME-09`).
pub async fn escrow_duel_wager_persisted(
    pool: &PgPool,
    scope_key: &str,
    guild_id: u64,
    challenger_id: u64,
    opponent_id: u64,
    wager: i64,
) -> sqlx::Result<DuelEscrowResult> {
    if challenger_id == opponent_id || wager < 0 {
        return Err(sqlx::Error::Protocol(
            "invalid duel participants or negative wager".into(),
        ));
    }
    if wager == 0 {
        return Ok(DuelEscrowResult::Escrowed(None));
    }

    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[challenger_id, opponent_id]).await?;

    for uid in [challenger_id, opponent_id] {
        let updated = sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = coins - $1,
                updated_at = utc_now_iso()
            WHERE scope_key = $2 AND user_id = $3 AND coins >= $1
            "#,
        )
        .bind(wager)
        .bind(scope_key)
        .bind(uid as i64)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(DuelEscrowResult::InsufficientFunds);
        }
    }

    let (escrow_id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO tomato_duel_escrows (
            scope_key, guild_id, challenger_id, opponent_id, wager_coins, status
        )
        VALUES ($1, $2, $3, $4, $5, 'active')
        RETURNING id
        "#,
    )
    .bind(scope_key)
    .bind(guild_id as i64)
    .bind(challenger_id as i64)
    .bind(opponent_id as i64)
    .bind(wager)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DuelEscrowResult::Escrowed(Some(escrow_id)))
}

/// Atomically refund a persisted `'active'` duel escrow by ID (`CHAOS-08 / GAME-09`).
///
/// Returns `Ok(true)` if the escrow transitioned `'active' -> 'refunded'` and credited surviving
/// `tomato_stats` rows. Returns `Ok(false)` if the escrow was already settled/refunded or deleted
/// by GDPR erasure (without recreating any `tomato_stats` rows).
pub async fn refund_duel_escrow(pool: &PgPool, escrow_id: i64) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let Some(row): Option<DuelEscrowRow> = sqlx::query_as(
        r#"
        SELECT id, scope_key, guild_id, challenger_id, opponent_id, wager_coins, status
        FROM tomato_duel_escrows
        WHERE id = $1
        FOR UPDATE
        "#,
    )
    .bind(escrow_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        tx.commit().await?;
        return Ok(false);
    };

    if row.status != "active" {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        "UPDATE tomato_duel_escrows SET status = 'refunded' WHERE id = $1 AND status = 'active'",
    )
    .bind(escrow_id)
    .execute(&mut *tx)
    .await?;

    let c_uid = row.challenger_id.max(0) as u64;
    let o_uid = row.opponent_id.max(0) as u64;
    lock_existing_stats_rows(&mut tx, &row.scope_key, &[c_uid, o_uid]).await?;

    let amt = row.wager_coins.clamp(0, MAX_TOMATO_COINS);
    for uid in [row.challenger_id, row.opponent_id] {
        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = LEAST(coins + $1, $2),
                updated_at = utc_now_iso()
            WHERE scope_key = $3 AND user_id = $4
            "#,
        )
        .bind(amt)
        .bind(MAX_TOMATO_COINS)
        .bind(&row.scope_key)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(true)
}

/// Atomically settle a persisted duel escrow (`CHAOS-08 / GAME-09`).
///
/// Returns `Ok(None)` without recreating `tomato_stats` if the escrow row was already settled,
/// refunded, or deleted by mid-duel GDPR erasure.
pub async fn settle_duel_escrow(
    pool: &PgPool,
    escrow_id: Option<i64>,
    scope_key: &str,
    winner_id: u64,
    loser_id: u64,
    wager: i64,
) -> sqlx::Result<Option<DuelSettlement>> {
    if winner_id == loser_id || wager < 0 {
        return Err(sqlx::Error::Protocol(
            "invalid duel settlement participants or negative wager".into(),
        ));
    }
    if wager == 0 {
        let existing_balance: Option<(i64,)> =
            sqlx::query_as("SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
                .bind(scope_key)
                .bind(winner_id as i64)
                .fetch_optional(pool)
                .await?;
        return Ok(Some(DuelSettlement {
            paid_amount: 0,
            winner_balance: existing_balance.map(|(c,)| c).unwrap_or(0),
        }));
    }

    let Some(eid) = escrow_id else {
        return Ok(None);
    };

    let mut tx = pool.begin().await?;
    let Some(row): Option<DuelEscrowRow> = sqlx::query_as(
        r#"
        SELECT id, scope_key, guild_id, challenger_id, opponent_id, wager_coins, status
        FROM tomato_duel_escrows
        WHERE id = $1
        FOR UPDATE
        "#,
    )
    .bind(eid)
    .fetch_optional(&mut *tx)
    .await?
    else {
        // Escrow was deleted (e.g. mid-duel GDPR erasure): never resurrect `tomato_stats`.
        tx.commit().await?;
        return Ok(None);
    };

    if row.status != "active" {
        tx.commit().await?;
        return Ok(None);
    }

    let w_i64 = winner_id as i64;
    let l_i64 = loser_id as i64;
    let participants_match = row.scope_key == scope_key
        && ((row.challenger_id == w_i64 && row.opponent_id == l_i64)
            || (row.challenger_id == l_i64 && row.opponent_id == w_i64));
    if !participants_match {
        tx.rollback().await?;
        return Err(sqlx::Error::Protocol(
            "duel escrow participants or scope mismatch".into(),
        ));
    }

    sqlx::query(
        "UPDATE tomato_duel_escrows SET status = 'settled' WHERE id = $1 AND status = 'active'",
    )
    .bind(eid)
    .execute(&mut *tx)
    .await?;

    let effective_wager = row.wager_coins.clamp(0, MAX_TOMATO_COINS);
    let pot = effective_wager.saturating_mul(2).min(MAX_TOMATO_COINS);
    lock_existing_stats_rows(&mut tx, &row.scope_key, &[winner_id, loser_id]).await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET duels_lost = duels_lost + 1,
            updated_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2
        "#,
    )
    .bind(&row.scope_key)
    .bind(l_i64)
    .execute(&mut *tx)
    .await?;

    let winner_row: Option<(i64,)> = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            duels_won = duels_won + 1,
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        RETURNING coins
        "#,
    )
    .bind(pot)
    .bind(MAX_TOMATO_COINS)
    .bind(&row.scope_key)
    .bind(w_i64)
    .fetch_optional(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Some(DuelSettlement {
        paid_amount: effective_wager,
        winner_balance: winner_row.map(|(c,)| c).unwrap_or(0),
    }))
}

/// Refund any stale `'active'` duel escrows older than `min_age_secs` (startup crash recovery &
/// background reconciliation for `CHAOS-08 / GAME-09`).
pub async fn refund_stale_duel_escrows(
    pool: &PgPool,
    now: DateTime<Utc>,
    min_age_secs: i64,
) -> sqlx::Result<usize> {
    let cutoff = now - chrono::Duration::seconds(min_age_secs.max(0));
    let stale_ids: Vec<(i64,)> = sqlx::query_as(
        r#"
        SELECT id
        FROM tomato_duel_escrows
        WHERE status = 'active' AND created_at <= $1
        ORDER BY id ASC
        LIMIT 200
        "#,
    )
    .bind(cutoff)
    .fetch_all(pool)
    .await?;

    let mut refunded = 0usize;
    for (eid,) in stale_ids {
        if refund_duel_escrow(pool, eid).await? {
            refunded += 1;
        }
    }
    Ok(refunded)
}

/// Atomically escrow `wager` coins from BOTH duelists upon duel acceptance (backwards-compatible
/// wrapper backed by `tomato_duel_escrows`).
pub async fn escrow_duel_wager(
    pool: &PgPool,
    scope_key: &str,
    challenger_id: u64,
    opponent_id: u64,
    wager: i64,
) -> sqlx::Result<bool> {
    let guild_id = scope_key
        .strip_prefix("guild:")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    match escrow_duel_wager_persisted(pool, scope_key, guild_id, challenger_id, opponent_id, wager)
        .await?
    {
        DuelEscrowResult::Escrowed(_) => Ok(true),
        DuelEscrowResult::InsufficientFunds => Ok(false),
    }
}

/// Refund an escrowed duel wager to both duelists (no-op if escrow was deleted by GDPR erasure
/// or already settled/refunded).
pub async fn refund_duel_wager(
    pool: &PgPool,
    scope_key: &str,
    challenger_id: u64,
    opponent_id: u64,
    wager: i64,
) -> sqlx::Result<()> {
    if wager <= 0 || challenger_id == opponent_id {
        return Ok(());
    }
    if let Some(eid) =
        find_latest_active_duel_escrow(pool, scope_key, challenger_id, opponent_id, wager).await?
    {
        let _ = refund_duel_escrow(pool, eid).await?;
    }
    Ok(())
}

/// Settle an already-escrowed duel (no-op without recreating `tomato_stats` if escrow was deleted
/// by GDPR erasure).
pub async fn settle_escrowed_duel(
    pool: &PgPool,
    scope_key: &str,
    winner_id: u64,
    loser_id: u64,
    wager: i64,
) -> sqlx::Result<DuelSettlement> {
    if winner_id == loser_id || wager < 0 {
        return Err(sqlx::Error::Protocol(
            "invalid duel settlement participants or negative wager".into(),
        ));
    }
    let escrow_id = if wager > 0 {
        find_latest_active_duel_escrow(pool, scope_key, winner_id, loser_id, wager).await?
    } else {
        None
    };
    let settled =
        settle_duel_escrow(pool, escrow_id, scope_key, winner_id, loser_id, wager).await?;
    Ok(settled.unwrap_or(DuelSettlement {
        paid_amount: 0,
        winner_balance: 0,
    }))
}

/// Atomically settle an unescrowed duel directly.
pub async fn record_duel_result(
    pool: &PgPool,
    scope_key: &str,
    winner_id: u64,
    loser_id: u64,
    wager: i64,
) -> sqlx::Result<DuelSettlement> {
    if winner_id == loser_id {
        return Err(sqlx::Error::Protocol(
            "duel winner and loser must be distinct users".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[winner_id, loser_id]).await?;

    let (loser_balance,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE scope_key = $1 AND user_id = $2")
            .bind(scope_key)
            .bind(loser_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    let paid_amount = wager.max(0).min(loser_balance.max(0));
    let record_wl: i64 = if wager > 0 { 1 } else { 0 };

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - $1,
            duels_lost = duels_lost + $2,
            updated_at = utc_now_iso()
        WHERE scope_key = $3 AND user_id = $4
        "#,
    )
    .bind(paid_amount)
    .bind(record_wl)
    .bind(scope_key)
    .bind(loser_id as i64)
    .execute(&mut *tx)
    .await?;

    let (winner_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = LEAST(coins + $1, $2),
            duels_won = duels_won + $3,
            updated_at = utc_now_iso()
        WHERE scope_key = $4 AND user_id = $5
        RETURNING coins
        "#,
    )
    .bind(paid_amount.min(MAX_TOMATO_COINS))
    .bind(MAX_TOMATO_COINS)
    .bind(record_wl)
    .bind(scope_key)
    .bind(winner_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DuelSettlement {
        paid_amount,
        winner_balance,
    })
}
