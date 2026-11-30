use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;

use super::inventory::add_to_inventory_tx;
use super::{
    DAILY_COOLDOWN_HOURS, DAILY_STREAK_GRACE_HOURS, ITEM_FRESH_BASIL, SELECT_STATS_BY_USER_SQL,
    STARTER_COINS, TomatoEconomySummary, TomatoStatField, TomatoStats, ensure_stats_row,
    roll_lootbox_with_pity,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoinTransferResult {
    Transferred {
        sender_balance: i64,
        recipient_balance: i64,
    },
    InsufficientFunds {
        sender_balance: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DailyClaimResult {
    Claimed {
        reward: i64,
        streak_bonus: i64,
        new_balance: i64,
        streak: i64,
        best_streak: i64,
        weekly_bonus_item: Option<&'static str>,
    },
    OnCooldown {
        hours: i64,
        minutes: i64,
        next_available_unix: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityMilestoneProgress {
    pub message_count: i64,
    pub reached_milestone: bool,
    pub basil_only: bool,
}

/// Read-only lookup of a user's `tomato_stats` row (returns `None` if user hasn't played yet).
pub async fn get_stats(pool: &SqlitePool, user_id: u64) -> sqlx::Result<Option<TomatoStats>> {
    sqlx::query_as(SELECT_STATS_BY_USER_SQL)
        .bind(user_id as i64)
        .fetch_optional(pool)
        .await
}

/// Fetch or create a user's `tomato_stats` row.
pub async fn get_or_create_stats(pool: &SqlitePool, user_id: u64) -> sqlx::Result<TomatoStats> {
    ensure_stats_row(pool, user_id).await?;
    get_stats(pool, user_id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)
}

/// Atomically claim the starter pack (5 Regular Tomatoes + 50 Tomato Coins, once per user).
pub async fn claim_starter_tomatoes(pool: &SqlitePool, user_id: u64) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET claimed_starter = 1,
            coins = coins + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND claimed_starter = 0
        "#,
    )
    .bind(STARTER_COINS)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    add_to_inventory_tx(&mut tx, user_id, "Regular Tomato", 5).await?;
    add_to_inventory_tx(&mut tx, user_id, ITEM_FRESH_BASIL, 2).await?;
    tx.commit().await?;
    Ok(true)
}

/// Atomically check the 22-hour cooldown and grant base coins + daily streak bonus.
pub async fn process_daily_claim(
    pool: &SqlitePool,
    user_id: u64,
    base_reward_coins: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<DailyClaimResult> {
    process_daily_claim_with_bonus(pool, user_id, base_reward_coins, now, 0.25).await
}

/// Atomically check the 22-hour cooldown, advance/reset `daily_streak` (48h grace window),
/// apply streak bonus (`+10 * min(streak - 1, 10)`), and award a free pity-aware bonus
/// lootbox item on every 7th consecutive day.
pub async fn process_daily_claim_with_bonus(
    pool: &SqlitePool,
    user_id: u64,
    base_reward_coins: i64,
    now: DateTime<Utc>,
    weekly_bonus_roll: f64,
) -> sqlx::Result<DailyClaimResult> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let (last_claim, current_coins, prev_streak, prev_best, prev_pity): (
        Option<String>,
        i64,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT last_daily_claim, coins, daily_streak, best_daily_streak, lootbox_pity FROM tomato_stats WHERE user_id = ?",
    )
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let cooldown = Duration::hours(DAILY_COOLDOWN_HOURS);
    let grace = Duration::hours(DAILY_STREAK_GRACE_HOURS);
    let mut next_streak = 1i64;

    if let Some(last_str) = last_claim
        && let Ok(last_dt) = DateTime::parse_from_rfc3339(&last_str)
    {
        let last_utc = last_dt.with_timezone(&Utc);
        let elapsed = now.signed_duration_since(last_utc);
        if elapsed < cooldown {
            let remaining = cooldown - elapsed;
            let total_minutes = remaining.num_minutes().max(0);
            let hours = total_minutes / 60;
            let minutes = total_minutes % 60;
            let next_available_unix = (last_utc + cooldown).timestamp();
            tx.commit().await?;
            return Ok(DailyClaimResult::OnCooldown {
                hours,
                minutes,
                next_available_unix,
            });
        }
        if elapsed <= grace {
            next_streak = prev_streak.saturating_add(1).max(1);
        }
    }

    let best_streak = prev_best.max(next_streak);
    let streak_bonus = 10 * (next_streak - 1).clamp(0, 10);
    let total_reward = base_reward_coins.max(0).saturating_add(streak_bonus);
    let new_balance = current_coins.saturating_add(total_reward);
    let now_str = now.to_rfc3339();

    let (weekly_bonus_item, new_pity) = if next_streak % 7 == 0 {
        let (item, updated_pity) = roll_lootbox_with_pity(prev_pity, weekly_bonus_roll);
        add_to_inventory_tx(&mut tx, user_id, item, 1).await?;
        (Some(item), updated_pity)
    } else {
        (None, prev_pity)
    };

    add_to_inventory_tx(&mut tx, user_id, ITEM_FRESH_BASIL, 1).await?;

    sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = ?,
            last_daily_claim = ?,
            daily_streak = ?,
            best_daily_streak = ?,
            lootbox_pity = ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        "#,
    )
    .bind(new_balance)
    .bind(now_str)
    .bind(next_streak)
    .bind(best_streak)
    .bind(new_pity)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(DailyClaimResult::Claimed {
        reward: total_reward,
        streak_bonus,
        new_balance,
        streak: next_streak,
        best_streak,
        weekly_bonus_item,
    })
}

/// Atomically increment one of the whitelisted numeric stat columns.
pub async fn increment_stat(
    pool: &SqlitePool,
    user_id: u64,
    field: TomatoStatField,
    delta: i64,
) -> sqlx::Result<()> {
    if delta < 0 {
        return Err(sqlx::Error::Protocol(
            "stat increment delta must be non-negative".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    sqlx::query(field.increment_sql())
        .bind(delta)
        .bind(user_id as i64)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

/// Increment `message_count` and evaluate/update the persisted `next_milestone`.
/// Short-circuits without incrementing or triggering drops if the user is opted out.
pub async fn record_activity_message(
    pool: &SqlitePool,
    user_id: u64,
    next_gap: i64,
) -> sqlx::Result<ActivityMilestoneProgress> {
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, user_id).await?;

    let (opted_out, basil_only, prev_count): (bool, bool, i64) = sqlx::query_as(
        "SELECT CAST(opted_out AS BOOLEAN), CAST(basil_only AS BOOLEAN), message_count FROM tomato_stats WHERE user_id = ?",
    )
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if opted_out {
        tx.commit().await?;
        return Ok(ActivityMilestoneProgress {
            message_count: prev_count,
            reached_milestone: false,
            basil_only,
        });
    }

    let (count, milestone): (i64, Option<i64>) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET message_count = message_count + 1,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING message_count, next_milestone
        "#,
    )
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    let reached_milestone = match milestone {
        None => {
            sqlx::query("UPDATE tomato_stats SET next_milestone = ? WHERE user_id = ?")
                .bind(count + next_gap)
                .bind(user_id as i64)
                .execute(&mut *tx)
                .await?;
            false
        }
        Some(target) if count >= target => {
            sqlx::query("UPDATE tomato_stats SET next_milestone = ? WHERE user_id = ?")
                .bind(count + next_gap)
                .bind(user_id as i64)
                .execute(&mut *tx)
                .await?;
            true
        }
        Some(_) => false,
    };

    tx.commit().await?;
    Ok(ActivityMilestoneProgress {
        message_count: count,
        reached_milestone,
        basil_only,
    })
}

pub async fn get_leaderboard(
    pool: &SqlitePool,
    field: TomatoStatField,
    limit: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    get_leaderboard_page(pool, field, limit, 0).await
}

pub async fn get_leaderboard_page(
    pool: &SqlitePool,
    field: TomatoStatField,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<TomatoStats>> {
    sqlx::query_as(field.leaderboard_sql())
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(pool)
        .await
}

pub async fn count_leaderboard_players(
    pool: &SqlitePool,
    field: TomatoStatField,
) -> sqlx::Result<i64> {
    let (count,): (i64,) = sqlx::query_as(field.count_sql()).fetch_one(pool).await?;
    Ok(count)
}

/// 1-based leaderboard rank for a user on a given `TomatoStatField` (`None` if value is 0 or unranked).
pub async fn get_user_rank(
    pool: &SqlitePool,
    user_id: u64,
    field: TomatoStatField,
) -> sqlx::Result<Option<i64>> {
    let Some((Some(val),)) = sqlx::query_as::<_, (Option<i64>,)>(field.select_value_sql())
        .bind(user_id as i64)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    if val <= 0 {
        return Ok(None);
    }
    let (rank,): (i64,) = sqlx::query_as(field.rank_sql())
        .bind(val)
        .bind(val)
        .bind(user_id as i64)
        .fetch_one(pool)
        .await?;
    Ok(Some(rank))
}

/// Atomically transfer Tomato Coins from `sender_id` to `recipient_id`.
pub async fn transfer_coins(
    pool: &SqlitePool,
    sender_id: u64,
    recipient_id: u64,
    amount: i64,
) -> sqlx::Result<CoinTransferResult> {
    if amount <= 0 || sender_id == recipient_id {
        let sender_balance = get_stats(pool, sender_id)
            .await?
            .map(|s| s.coins)
            .unwrap_or(0);
        return Ok(CoinTransferResult::InsufficientFunds { sender_balance });
    }
    let mut tx = pool.begin().await?;
    ensure_stats_row(&mut *tx, sender_id).await?;
    ensure_stats_row(&mut *tx, recipient_id).await?;

    let updated = sqlx::query(
        r#"
        UPDATE tomato_stats
        SET coins = coins - ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ? AND coins >= ?
        "#,
    )
    .bind(amount)
    .bind(sender_id as i64)
    .bind(amount)
    .execute(&mut *tx)
    .await?;

    let (sender_balance,): (i64,) =
        sqlx::query_as("SELECT coins FROM tomato_stats WHERE user_id = ?")
            .bind(sender_id as i64)
            .fetch_one(&mut *tx)
            .await?;

    if updated.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(CoinTransferResult::InsufficientFunds { sender_balance });
    }

    let (recipient_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE tomato_stats
        SET coins = coins + ?,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE user_id = ?
        RETURNING coins
        "#,
    )
    .bind(amount)
    .bind(recipient_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(CoinTransferResult::Transferred {
        sender_balance,
        recipient_balance,
    })
}

/// Aggregate summary of the Tomato Game economy for the dashboard.
pub async fn get_economy_summary(pool: &SqlitePool) -> sqlx::Result<TomatoEconomySummary> {
    sqlx::query_as(
        r#"
        SELECT
            COUNT(*) AS total_players,
            COALESCE(SUM(coins), 0) AS total_coins,
            COALESCE(SUM(tomatoes_thrown), 0) AS total_thrown,
            COALESCE(SUM(tomatoes_landed), 0) AS total_landed,
            COALESCE(SUM(tomatoes_dodged), 0) AS total_dodged,
            COALESCE(SUM(CASE WHEN opted_out != 0 THEN 1 ELSE 0 END), 0) AS opted_out_count,
            COALESCE(SUM(perfect_catches), 0) AS total_perfect_catches,
            COALESCE(SUM(duels_won), 0) AS total_duels
        FROM tomato_stats
        "#,
    )
    .fetch_one(pool)
    .await
}
