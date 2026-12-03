use sqlx::PgPool;

use super::economy::MAX_TOMATO_COINS;
use super::inventory::{add_to_inventory_tx, remove_from_inventory_tx};
use super::{
    BASIL_BUFF_BONUS_COINS, ITEM_TOMATO_UMBRELLA, ensure_and_lock_stats_rows, ensure_stats_row,
};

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

/// Atomically escrow `wager` coins from BOTH duelists upon duel acceptance.
pub async fn escrow_duel_wager(
    pool: &PgPool,
    scope_key: &str,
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
            return Ok(false);
        }
    }

    tx.commit().await?;
    Ok(true)
}

/// Refund an escrowed duel wager to both duelists.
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
    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[challenger_id, opponent_id]).await?;

    let amt = wager.min(MAX_TOMATO_COINS);
    for uid in [challenger_id, opponent_id] {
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
        .bind(uid as i64)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Settle an already-escrowed duel.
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
    let pot = wager.saturating_mul(2).min(MAX_TOMATO_COINS);
    let record_wl: i64 = if wager > 0 { 1 } else { 0 };

    let mut tx = pool.begin().await?;
    ensure_and_lock_stats_rows(&mut tx, scope_key, &[winner_id, loser_id]).await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET duels_lost = duels_lost + $1,
            updated_at = utc_now_iso()
        WHERE scope_key = $2 AND user_id = $3
        "#,
    )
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
    .bind(pot)
    .bind(MAX_TOMATO_COINS)
    .bind(record_wl)
    .bind(scope_key)
    .bind(winner_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DuelSettlement {
        paid_amount: wager,
        winner_balance,
    })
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
