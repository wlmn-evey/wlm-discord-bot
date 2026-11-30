use sqlx::SqlitePool;

use super::inventory::{add_to_inventory_tx, remove_from_inventory_tx};
use super::{BASIL_BUFF_BONUS_COINS, ITEM_TOMATO_UMBRELLA, ensure_stats_row};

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

/// Atomically record a landed throw: increments thrower's `tomatoes_thrown` & `tomatoes_landed`,
/// advances hit streak & best hit streak, awards `base_coins` + hot-hand streak bonus
/// (`+5 * min(streak-2, 5)` at 3+), and optionally increments target's `times_hit`.
pub async fn record_throw_hit(
    pool: &SqlitePool,
    thrower_id: u64,
    target_id: u64,
    base_coins: i64,
    count_target_hit: bool,
) -> sqlx::Result<ThrowHitOutcome> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    ensure_stats_row(&mut *tx, target_id).await?;

    let (prev_streak, prev_buff): (i64, i64) = sqlx::query_as(
        "SELECT current_hit_streak, basil_buff_charges FROM tomato_stats WHERE user_id = ?",
    )
    .bind(thrower_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let hit_streak = prev_streak.saturating_add(1);
    let streak_bonus_coins = if hit_streak >= 3 {
        5 * (hit_streak - 2).clamp(1, 5)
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
        .saturating_add(basil_bonus_coins);

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            tomatoes_landed = tomatoes_landed + 1,
            coins = coins + ?,
            current_hit_streak = ?,
            best_hit_streak = MAX(best_hit_streak, ?),
            basil_buff_charges = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(total_coins_earned)
    .bind(hit_streak)
    .bind(hit_streak)
    .bind(next_buff)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    if count_target_hit {
        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET times_hit = times_hit + 1,
                current_dodge_streak = 0,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            WHERE user_id = ?
            "#,
        )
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

/// Atomically record a standard dodge: increments thrower's `tomatoes_thrown` & resets their hit
/// streak, awards `dodge_coins` (+ Fresh Basil Buff if active) to target, and advances dodge streak.
pub async fn record_throw_dodge(
    pool: &SqlitePool,
    thrower_id: u64,
    target_id: u64,
    dodge_coins: i64,
) -> sqlx::Result<DodgeOutcome> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    ensure_stats_row(&mut *tx, target_id).await?;

    let (prev_buff,): (i64,) =
        sqlx::query_as("SELECT basil_buff_charges FROM tomato_stats WHERE user_id = ?")
            .bind(target_id as i64)
            .fetch_one(&mut *tx)
            .await?;
    let (basil_bonus_coins, next_buff) = if prev_buff > 0 {
        (BASIL_BUFF_BONUS_COINS, prev_buff - 1)
    } else {
        (0, 0)
    };
    let total_coins_earned = dodge_coins.max(0).saturating_add(basil_bonus_coins);

    let (dodge_streak, best_dodge_streak): (i64, i64) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET tomatoes_dodged = tomatoes_dodged + 1,
            coins = coins + ?,
            current_dodge_streak = current_dodge_streak + 1,
            best_dodge_streak = MAX(best_dodge_streak, current_dodge_streak + 1),
            basil_buff_charges = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING current_dodge_streak, best_dodge_streak
        "#,
    )
    .bind(total_coins_earned)
    .bind(next_buff)
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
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

/// Atomically record a reflex Perfect Catch: transfers the caught tomato 1:1 into target's
/// inventory (zero coin inflation!), increments thrower's `tomatoes_thrown` (resetting hit streak),
/// increments target's `perfect_catches` + dodge streak, and tracks `fastest_dodge_ms`.
pub async fn record_perfect_catch(
    pool: &SqlitePool,
    thrower_id: u64,
    target_id: u64,
    item_name: &str,
    elapsed_ms: i64,
) -> sqlx::Result<PerfectCatchOutcome> {
    let clamped_ms = elapsed_ms.max(1);
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    ensure_stats_row(&mut *tx, target_id).await?;

    let (prev_fastest,): (Option<i64>,) =
        sqlx::query_as("SELECT fastest_dodge_ms FROM tomato_stats WHERE user_id = ?")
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
            fastest_dodge_ms = ?,
            current_dodge_streak = current_dodge_streak + 1,
            best_dodge_streak = MAX(best_dodge_streak, current_dodge_streak + 1),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING current_dodge_streak
        "#,
    )
    .bind(fastest_dodge_ms)
    .bind(target_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    add_to_inventory_tx(&mut tx, target_id, item_name, 1).await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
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
/// If owned, increments thrower's `tomatoes_thrown` and breaks their hit streak while protecting
/// target's `times_hit` and dodge streak.
pub async fn record_umbrella_block(
    pool: &SqlitePool,
    thrower_id: u64,
    target_id: u64,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    ensure_stats_row(&mut *tx, target_id).await?;

    let consumed = remove_from_inventory_tx(&mut tx, target_id, ITEM_TOMATO_UMBRELLA, 1).await?;
    if !consumed {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Record a Rotten Tomato backfire (counts as thrown and breaks thrower's hit streak).
pub async fn record_backfire(pool: &SqlitePool, thrower_id: u64) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            current_hit_streak = 0,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Record a Mystery Tomato boomerang (counts as thrown, splats the thrower, and breaks hit streak).
pub async fn record_boomerang(pool: &SqlitePool, thrower_id: u64) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            times_hit = times_hit + 1,
            current_hit_streak = 0,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Record a Mystery Tomato Confetti Dud (counts as thrown + consolation coins, breaks hit streak).
pub async fn record_confetti_dud(
    pool: &SqlitePool,
    thrower_id: u64,
    consolation_coins: i64,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            coins = coins + ?,
            current_hit_streak = 0,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(consolation_coins.max(0))
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Record a Mystery Tomato Coin Piñata (counts as thrown & landed, awards `coins_each` to both).
pub async fn record_mystery_pinata(
    pool: &SqlitePool,
    thrower_id: u64,
    target_id: u64,
    coins_each: i64,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, thrower_id).await?;
    ensure_stats_row(&mut *tx, target_id).await?;

    let amt = coins_each.max(0);
    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET tomatoes_thrown = tomatoes_thrown + 1,
            tomatoes_landed = tomatoes_landed + 1,
            coins = coins + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(amt)
    .bind(thrower_id as i64)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(amt)
    .bind(target_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Atomically escrow `wager` coins from BOTH duelists upon duel acceptance (eliminates freeroll
/// TOCTOU where a duelist drains their balance mid-duel). Returns `false` and rolls back if either
/// duelist lacks sufficient coins.
pub async fn escrow_duel_wager(
    pool: &SqlitePool,
    challenger_id: u64,
    opponent_id: u64,
    wager: i64,
) -> sqlx::Result<bool> {
    if challenger_id == opponent_id || wager < 0 {
        return Err(sqlx::Error::Protocol(
            "invalid duel participants or negative wager".into(),
        ));
    }
    if wager == 0 {
        return Ok(true);
    }

    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, challenger_id).await?;
    ensure_stats_row(&mut *tx, opponent_id).await?;

    for uid in [challenger_id, opponent_id] {
        let updated = sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = coins - ?,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            WHERE user_id = ? AND coins >= ?
            "#,
        )
        .bind(wager)
        .bind(uid as i64)
        .bind(wager)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }
    }

    tx.commit().await?;
    Ok(true)
}

/// Refund an escrowed duel wager to both duelists (on draw timeout, shutdown, or Discord error).
pub async fn refund_duel_wager(
    pool: &SqlitePool,
    challenger_id: u64,
    opponent_id: u64,
    wager: i64,
) -> sqlx::Result<()> {
    if wager <= 0 || challenger_id == opponent_id {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, challenger_id).await?;
    ensure_stats_row(&mut *tx, opponent_id).await?;

    for uid in [challenger_id, opponent_id] {
        sqlx::query(
            r#"
            UPDATE tomato_stats
            SET coins = coins + ?,
                updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
            WHERE user_id = ?
            "#,
        )
        .bind(wager)
        .bind(uid as i64)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Settle an already-escrowed duel: awards the full pot (`2 * wager`) to `winner_id` and updates
/// `duels_won` / `duels_lost` when `wager > 0` (preventing zero-risk friendly win-trading).
pub async fn settle_escrowed_duel(
    pool: &SqlitePool,
    winner_id: u64,
    loser_id: u64,
    wager: i64,
) -> sqlx::Result<DuelSettlement> {
    if winner_id == loser_id || wager < 0 {
        return Err(sqlx::Error::Protocol(
            "invalid duel settlement participants or negative wager".into(),
        ));
    }
    let pot = wager.saturating_mul(2);
    let record_wl: i64 = if wager > 0 { 1 } else { 0 };

    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, winner_id).await?;
    ensure_stats_row(&mut *tx, loser_id).await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET duels_lost = duels_lost + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(record_wl)
    .bind(loser_id as i64)
    .execute(&mut *tx)
    .await?;

    let (winner_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            duels_won = duels_won + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING coins
        "#,
    )
    .bind(pot)
    .bind(record_wl)
    .bind(winner_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DuelSettlement {
        paid_amount: wager,
        winner_balance,
    })
}

/// Atomically settle an unescrowed duel directly (kept for legacy/direct callers).
pub async fn record_duel_result(
    pool: &SqlitePool,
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
    ensure_stats_row(&mut *tx, winner_id).await?;
    ensure_stats_row(&mut *tx, loser_id).await?;

    let (loser_balance,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE user_id = ?")
            .bind(loser_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    let paid_amount = wager.max(0).min(loser_balance.max(0));
    let record_wl: i64 = if wager > 0 { 1 } else { 0 };

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - ?,
            duels_lost = duels_lost + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(paid_amount)
    .bind(record_wl)
    .bind(loser_id as i64)
    .execute(&mut *tx)
    .await?;

    let (winner_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            duels_won = duels_won + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING coins
        "#,
    )
    .bind(paid_amount)
    .bind(record_wl)
    .bind(winner_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DuelSettlement {
        paid_amount,
        winner_balance,
    })
}
